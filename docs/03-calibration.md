# 03 — Calibration

## 1. Why calibration exists

The vision pipeline outputs model-space features (gaze angles, head pose, face position, iris offsets). That is **not** screen coordinates. Sources of mismatch:

- The gaze model was trained on other people, cameras, and screen setups.
- A webcam's position relative to the screen (top bezel, external mount, tilt) differs per setup.
- Users have individual geometry (eye position in socket, glasses, dominant eye, head posture).
- Head position relative to the screen changes the mapping non-linearly.

Calibration fits a per-user, per-display mapping from the 19-dimensional feature vector ([02 § 4](02-gaze-estimation.md#4-feature-vector-specification)) to screen coordinates. It is the accuracy lever that makes a ~5° raw model usable for ~48–96 px targets.

Layers:

1. **Gross mapping (fixed):** none in v1 — the regressor is trained directly in screen coordinates; without a profile we do not track (we prompt to calibrate). A permissive "uncalibrated preview" is out of scope.
2. **Per-user regressor (v1):** ridge regression on polynomial features; (v2) small MLP.
3. **Quick validation & drift handling:** every arm optionally runs a 3-point sanity check when drift is suspected/configured; failure prompts recalibration.

## 2. What is collected

A calibration session records, per target point on a display:

- Known target screen coordinates `(tx, ty)` in logical desktop coordinates (and normalised `(u, v)` in [0,1]² within the display).
- Time-windowed samples during the dwell period: each `GazeSample` (feature vector, quality flags, timestamp).
- Session context: `display_id`, display geometry and scale factor, camera id/name, timestamp, app version, model version, `feature_version`.

Samples taken while any quality gate fails or while the blink state is not fully open are dropped. A valid sample requires gaze confidence above threshold and no head-motion blur.

## 3. Calibration protocol (UX and timing)

### 3.1 Full calibration — 9 points (default)

| Step | Detail | Default timing |
| --- | --- | --- |
| Intro | Explain: sit comfortably, keep head roughly still (small natural movement ok), look at each dot as it appears, eyes open, don't chase the dot with your head. Provide "what to expect" and a privacy line ("processed locally, nothing leaves this device"). | User dismisses |
| Head/eye framing check | Live preview with face box + hint if face too small/off-centre/no face; require a stable face for 1 s before starting. | Until pass |
| Point sequence | 3×3 grid at 10% margins: (0.1, 0.1) … (0.9, 0.9); order: centre first, then corners, then edges — actually start with centre (rest point), then corners and edges to cover extremes. | 9 × 1.2 s = 10.8 s |
| Per point | Animated dot appears; ignore first 300 ms (saccade + settle); collect next 900 ms (~27 samples @30 fps; minimum 12 valid). If insufficient valid samples (blinks, looking away), repeat point once automatically (max 2 retries). | 1.2 s + retries |
| Fit | Fit regressor (§ 4); compute training residuals and 5-fold leave-one-point-out error. | < 50 ms |
| Validation | 5 pseudo-random check points (one near each region + centre-ish, not on the training grid): collect samples like a calibration point, predict, show dot + measured error. | 5 × 1.2 s = 6 s |
| Result | Show median/p90 error and pass/warn/fail status; "Use this calibration" (enabled on pass; warn allows retry or "use anyway (dwell only — blink click disabled)"); explain what to do on fail. | User dismisses |

Total target: **≤ 30 s** including instructions for 9 points. Provide "Skip validation" option for advanced users (validation strongly recommended; skipping marks profile `unvalidated` and disables blink-click until validated).

### 3.2 Grid options

| Points | Layout | Use |
| --- | --- | --- |
| **9 (default)** | 3×3, margins 10% | normal desktop use; sufficient with polynomial ridge |
| 12 | 4×3, margins 8% | large monitors / users with more non-linear mapping |
| 16 | 4×4, margins 8% | ultrawide, multi-display single-regressor fallback, research |

Optional 1-point **recentre/nudge** (not a full refit): look at a crosshair at the screen centre; compute residual bias in screen px, subtract from predictions (bounded to ±150 px); update stored bias. Useful for posture drift ("recenter gaze") — available via overlay action/Settings, future hotkey; not in v1 hotkey set.

### 3.3 Point generation rules

- Margins ≥ 8% so targets aren't at absolute edges (webcams distort extremes and users tend to look slightly "at" not "through" screen edge).
- Random-ish jitter of ±2% on validation points to avoid memorising positions (does not apply to training points; deterministic seed stored in profile for reproducibility).
- Deterministic ordering: training = centre, TL, TR, BL, BR, top-mid, left-mid, right-mid, bottom-mid. Validation = 5 points with fixed seed per profile for comparability.
- Points shown on the display being calibrated; calibration UI window spans the union desktop (multi-display, see § 6) and the overlay masks other displays dimly.

### 3.4 Calibration UX rules

- Dot: 16–20 px circle, high contrast, animated shrinking ring for timing; audio tick optional (off by default).
- Avoid requiring the user to stare unnaturally long; 1.2 s per point is within normal viewing.
- Live "not seeing your eyes" hint if closure/quality stalls; pause collection, don't count the point as failed until retries exhausted.
- Allow full abort with `Esc`; nothing is saved on abort.
- First-run: calibration is offered when the app starts the first time **and** automatically when arming without a profile (Controller enters `Calibrating`).
- Calibration can be re-run from tray/settings at any time while disarmed (or while armed via "Recalibrate" which disarms first).
- Keep eyes open; if the user blinks during a point, the dropped frames are simply excluded. The collection window stays fixed at 900 ms; if the valid sample count is below 12, the point is repeated automatically (simpler and deterministic).

## 4. Mapping model

### 4.1 v1 — Ridge regression on polynomial features

For each calibrated display `d`, fit `f_d: R^19 → (u, v) ∈ [0,1]²` (normalised display coords), then convert to logical desktop pixels via display rect.

Feature expansion:

- Input `x` = 19 raw features ([02 § 4](02-gaze-estimation.md#4-feature-vector-specification)).
- Standardise: `z = (x - mean) / std` (stats stored in profile).
- Polynomial features degree 2: `φ(z) = [1, z_i, z_i z_j for i ≤ j]` → 1 + 19 + 190 = 210 terms. Optionally add degree-3 only for `gaze_yaw/pitch` × `face_cx/cy` terms? **No — keep degree 2 for v1**; evaluate in M1 whether degree-3 on gaze-only helps vs overfits.
- Fit two independent ridge regressions (for `u` and `v`) with the same feature matrix, `λ` chosen from `{1e-4 … 1e0}` by leave-one-point-out cross-validation on the 9/12/16 point groups (grouped by point to avoid leakage from temporal correlation).
- Sample weighting: weight samples by confidence; weight each point equally after per-point aggregation to avoid long-collected points dominating: prototype = fit on all samples with weight `1 / n_valid_at_point` so each calibration point contributes equally.
- Robustness: drop samples with residual > 4 × MAD after an initial fit (only if ≥ 80% remain), refit once.

**Why ridge/polynomial first:** tiny, fast, deterministic, works with 9 points × ~27 samples, easy to inspect, no training instability, and typically captures most of the gain for a fixed head zone. A small MLP is a v2 experiment only if error analysis shows systematic non-linear residuals (e.g., strong head-position interaction).

Output: predicted `(u, v)` clamped to [−0.02, 1.02] during fit evaluation, clamped to display bounds for cursor use.

### 4.2 v2 candidate — small MLP

- Architecture: 19 → 64 → 64 → 2, GELU, dropout 0.1, trained with AdamW on CPU in the Rust research crate (`candle`) and exported to ONNX.
- Only adopt if it beats ridge by ≥ 15% median error on the internal benchmark without longer calibration.
- Keep the `ScreenMapping` trait so both are interchangeable; profile records `mapping_kind: "ridge_v1" | "mlp_v1"`.

### 4.3 Per-display calibration and multi-monitor

Profile structure: one `CalibrationProfile` per **layout fingerprint**, containing `DisplayCalibration` entries for every calibrated display, plus a display-selection rule.

- **v1 scope:** primary/selected display calibration is mandatory; additional displays are calibrated on demand ("Calibrate this display" while it is the active display).
- **Display selection during tracking:** predict `(u, v)` for each calibrated display from the same feature vector; choose the display with the best (lowest) regression residual proxy — simpler heuristic:
  1. If only one display is calibrated → always it; clamp pointer to it.
  2. If multiple are calibrated: predict `u` for each display; choose display whose predicted `(u, v)` is most interior (both coords within [0.05, 0.95]) and whose calibration error is lowest; apply hysteresis (stay on current display until another display's prediction is clearly better for 300 ms).
  3. Track last-used display; do not switch displays while in `Dwell` or `BlinkPending`.
- **Multi-display alternative (design option, not v1):** a single regressor in union virtual-desktop coordinates normalised by the bounding box. Simpler selection, but loses precision and is sensitive to asymmetric layouts/scale; list as an option for M3 evaluation.
- Each display's calibration validates against **its own** check points (validation points shown on that display).

### 4.4 Calibration profile fingerprint and invalidation

A profile is keyed by a `layout_fingerprint` computed from:

- sorted display list: `display_id` (plus a stable fallback: name + resolution + position), resolution, scale factor, relative virtual-desktop positions,
- camera identifier (name + stable device id if available),
- model id + version, `feature_version`,
- app schema version.

On arming (and on display-change events), compare the current fingerprint to each stored profile. Mismatch → profile marked stale → Controller enters `Calibrating` (or offers "Use stale profile for this session (dwell only)" — default: prompt recalibrate).

Drift that does not change the fingerprint (user shifted posture, camera bumped slightly, glasses, lighting change) is handled by validation and optional quick check (§ 5).

## 5. Validation and drift

### 5.1 Metrics computed at calibration

From the held-out validation points (and LOSO CV):

- per-point pixel error in logical px on that display, converted to degrees via a stored viewing-distance assumption (default 60 cm, derived from display physical size if EDID provides it) and to normalised display error;
- **median error**, **p90 error**, **max error**;
- residual bias direction (left/right/up/down) for diagnosis;
- calibration coverage: fraction of valid samples, retries.

### 5.2 Acceptance thresholds

Expressed in degrees (reference: ≈ 38 px per degree at 60 cm on 24″ 1080p):

| Status | Median error | p90 error | Behaviour |
| --- | --- | --- | --- |
| **Pass** | ≤ 2.0° | ≤ 3.0° | Profile valid; all gestures enabled |
| **Warn** | 2.0–3.0° | 3.0–4.0° | Allow with explicit "Use anyway"; profile marked degraded: dwell + long-blink click enabled only for targets via normal safety guards; show tip to retry |
| **Fail** | > 3.0° | > 4.0° | Block use; explain likely causes (lighting, glasses glare, head movement during calibration, face too far) and offer retry; no profile saved as valid |
| **Unvalidated** (skipped validation) | n/a | n/a | Treated as Warn without measurement; blink click disabled until a validation or quick check passes |

Calibration quality also feeds a "tracking confidence" indicator in the HUD; no silent acceptance of bad calibration.

### 5.3 Drift detection and recalibration

Drift sources: user slouches/leans, chair height changes, camera nudged, monitor tilt, glasses/contacts change, lighting changes, new session time-of-day, long sessions.

Mechanisms:

1. **Quick check (3 points):** optionally run at arm time when the profile is older than `quick_check_age_days` (default 7) or after `quick_check_sessions` (default 5) arming sessions, or after a "poor tracking" report. 3 check points (~4 s): if median error > 2.5° or bias shifted > 100 px → offer/invoke full recalibration; small bias only → apply recentre correction (§ 3.2 nudge).
2. **Behavioural signals (passive):** `fixation dispersion` (RMS of gaze prediction while the user holds a steady fixation) rising above profile baseline by > 50% for > 2 s → HUD hint "Tracking seems off — recalibrate?"; never auto-recalibrate silently. Click miss feedback: if a click lands but the user immediately re-dwells on the same spot (within 1.5 s), count as possible miss; after N (e.g., 3) misses show hint.
3. **Structural invalidation:** fingerprint change (display/camera/model change) → immediate recalibration required.
4. **Manual:** Settings/tray "Recalibrate" and "Recentre" actions; overlay shows a small recalibrate chip when drift hint is active.

### 5.4 Recalibration UX rules

- Never recalibrate automatically mid-session; disarm first if triggered while armed (prompt "Recalibrate now? [starts after disarming]").
- Store calibration history (last 3 profiles per fingerprint) for rollback if a new calibration is worse; "Use previous calibration" in settings.

## 6. Coordinate systems

- **Display-local normalised coords** `(u, v) ∈ [0,1]²`: what the regressor outputs. Mapping to logical px: `x = display.rect.x + u * display.rect.w`, `y = display.rect.y + v * display.rect.h` where `rect` is the display's rect in the OS virtual-desktop logical coordinate space (top-left origin; primary display origin (0,0) on Windows/macOS-compatible convention — platform adapter must normalise; on macOS, convert from bottom-left AppKit coordinates).
- **Logical pixels vs physical:** calibration and cursor use logical coords (points on macOS, DIPs on Windows per-monitor-DPI-aware, logical units on Wayland). Scale changes are part of the fingerprint.
- **Reference viewing distance:** default 60 cm used only for degree reporting; not needed for coordinate mapping.
- **Camera frame coordinates:** never leave the vision module.

## 7. Data flow of a calibration fit

```
target point p at (u_p, v_p)
  for each frame in collection window:
      sample = GazeSample (validated, eyes open, quality ok)
      if sample.quality.ok: add (x_sample, y=(u_p, v_p)) weighted by confidence
fit:
  aggregate per-point weights so each point has equal total weight
  standardise features (store mean/std)
  expand polynomial degree 2 (store expansion version)
  ridge solve for u and v with λ selected by grouped LOSO-CV
  outlier drop + single refit (if ≥80% remain)
  compute training residuals, LOSO metrics
validate on 5 held-out points → report status
persist profile (encrypted) if status != Fail
```

Pseudocode for ridge: solve `(Φᵀ W Φ + λI) w = Φᵀ W y` for `w_u`, `w_v` (same `Φ`).

## 8. Cold start and fallbacks

- **No profile:** arming enters `Calibrating` (full 9-point). No uncalibrated pointer control. This is deliberate: an uncalibrated cursor is worse than none and damages trust.
- **Calibration interrupted / failed:** return to `Disarmed`; previous valid profile (if any) remains untouched.
- **User can't finish calibration** (e.g., limited mobility): future accessibility path (assisted calibration), out of scope v1.
- **Model changed after calibration:** fingerprint includes model id/version → stale.
- **Camera changed:** fingerprint includes camera id → stale (if id unstable across reconnects, prompt offers "same setup" override which marks profile `unvalidated`).

## 9. Persistence

### 9.1 Stored objects

`calibration.json.enc` (encrypted with a key in the OS keystore: DPAPI on Windows, Keychain on macOS, Secret Service/libsecret on Linux; authenticated encryption e.g. ChaCha20-Poly1305 with random nonce). Even though the file holds derived features/coefficients rather than raw video, treat it as biometric-derived data: local-only, user-deletable, never synced.

Schema (after decryption):

```json
{
  "schema_version": 1,
  "profile_id": "uuid",
  "created_at": "2026-12-27T10:00:00Z",
  "app_version": "0.1.0",
  "model": { "id": "l2cs-r18", "version": "1.0.0" },
  "feature_version": 1,
  "layout_fingerprint": "sha256:…",
  "camera": { "name": "Integrated Camera", "id": "usb:vid:pid:serial-or-hash" },
  "geometry_assumption": { "viewing_distance_cm": 60 },
  "feature_stats": { "mean": [ …19 floats… ], "std": [ …19 floats… ] },
  "mapping": {
    "kind": "ridge_v1",
    "poly_degree": 2,
    "lambda": 0.01,
    "displays": [
      {
        "display_id": "…",
        "rect": { "x": 0, "y": 0, "w": 1920, "h": 1080 },
        "scale": 1.0,
        "grid": { "cols": 3, "rows": 3, "margin": 0.1 },
        "weights_u": [ …210 floats… ],
        "weights_v": [ …210 floats… ],
        "bias_recentre_px": [0, 0],
        "validation": {
          "median_deg": 1.4, "p90_deg": 2.2, "median_px": 53, "p90_px": 84,
          "status": "pass", "points": 5
        }
      }
    ],
    "selection": "single_display"
  },
  "blink_profile_ref": "intent-profile-uuid",
  "status": "valid"
}
```

Per-user profiles: v1 single OS user profile (`default`); structure supports multiple named profiles but no UI in v1.

### 9.2 Retention and deletion

- "Delete calibration" removes the entry + keystore key usage; "Delete all data" removes `<data-dir>` entirely.
- No raw frames are ever persisted by calibration by default. (If the M5 personal-adapter research opt-in exists, it is a separate explicit consent and stored encrypted, deleted after training unless opted in.)

## 10. Edge cases

| Case | Handling |
| --- | --- |
| User wears glasses | Allowed; validation catches failures; add reflection-specific tip during intro. |
| Strong dominant eye / strabismus | Regressor learns from both-eye features; validation decides pass/fail. If one eye is occluded/blind, vision must not fail: feature weighting and confidence handle missing eye landmarks (allow single-eye features with a flag; calibrate normally). |
| Head tilt (roll) | Roll in features; calibration intro asks "sit as you normally would". Extreme roll > 25° is gated. |
| User calibrates from an unusual posture then sits normally | Drift mechanisms (§ 5) catch via validation/quick check; intro says "sit the way you'll use it". |
| Face close / leaning forward | `face_w` feature learns some compensation; drift if beyond calibration range. |
| Calibration dot not visible because display is off to the side | Calibration window must be on that display; multi-display UX selects the display first. |
| User blinks throughout | Per-point min sample count triggers retries; after 2 retries, the point fails → calibration fails with explanation. |
| High-DPI mixed monitors | Logical coords per display + stored scale; fingerprint includes scale. |
| Camera auto-exposure changes between calibration and use | Drift hint; model/landmark stack should be robust; quality flags; tip to keep lighting consistent. |

## 11. Tests and acceptance criteria (calibration)

| Test | Criterion |
| --- | --- |
| Unit: regressor fit/predict on synthetic linear + quadratic ground truth | Recovers mapping with error < 5 px on held-out grid; determinism across runs |
| Unit: outlier rejection and per-point weighting | Robust to 10% corrupted samples |
| UI flow timing (manual, human) | 9 points + validation ≤ 30 s, ≤ 45 s p95 |
| Fit stability | Repeated calibration same user same session: median error difference ≤ 30% |
| Validation thresholds | Synthetic profiles with injected noise classify Pass/Warn/Fail correctly |
| Fingerprint | Changing display rect/scale/camera/model invalidates; changing app version does not |
| Encryption | File is unreadable without keystore; key loss → prompt recalibrate; deletion verified |
| Multi-display | Calibrate 2 displays; selection heuristic verified on scripted samples; hysteresis no flapping |
| Replay harness | Fitting on recorded sessions reproduces stored validation metrics (± 0.2°) |
| End-to-end (M1 gate) | 5 participants: ≥ 4 achieve Pass with default 3×3; median calibrated error ≤ 2.0° |

## 12. Open questions

1. Should validation points be predicted with the same fit as training (no — must be held out) and do we need two validation sets (within-range vs corners)? Default: 5 points incl. 4 quadrant-ish + centre, offset from training positions.
2. Is ridge on degree-2 polynomial enough, or do users hit systematic errors at head shifted positions that a small MLP fixes? Decide in M1 with residual analysis.
3. Do we need a viewing-distance/camera-height input at calibration time to improve the initial fit, or do `face_cy`/`face_w` features suffice?
4. Recalibration nudge: is a 1-point recentre safe enough to ship, or only a full recalibration? Validate in M2 study (measure pre/post nudge error and false-click rate).
5. Multi-monitor: calibrate all displays in one flow vs on-demand per display? Default v1: on-demand per display, primary required.
