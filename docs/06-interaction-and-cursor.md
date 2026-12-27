# 06 — Interaction & Cursor

## 1. Goals

- The pointer **goes where you look** with minimal jitter and without feeling laggy.
- A click **lands where you meant** — biased toward missing over misfiring.
- The user always knows the state: armed, tracking quality, dwell progress, click fired, paused.
- Eye control never fights the physical mouse/keyboard.
- Nothing surprising happens at disarm.

## 2. Pointer strategy (ADR-0005)

**Decision: move the real OS cursor according to calibrated gaze, and draw a non-interactive overlay (reticle, dwell ring, HUD hints) on top.**

| Approach | How | Pros | Cons |
| --- | --- | --- | --- |
| **A. Real cursor moves (chosen)** | `PointerBackend::move_pointer` to calibrated `(x, y)`; click via OS API at the current cursor position | Hover/tooltips/menus work; target apps hit-test normally; web content hover states work; click is just a click | Cursor "jumps" when arming; must coexist with physical mouse; injected click rides on whatever is under cursor |
| B. Virtual reticle only; inject click at coordinates | Reticle overlay drawn; click injected at coordinates without moving the system cursor | Original cursor untouched; no mouse tug-of-war | No hover events; many menus/tooltips/hover controls don't open before click; double-click detection and drag semantics diverge from OS; target apps that track hover behave inconsistently; worse for general productivity |
| C. Hybrid | Reticle visible; real cursor follows when dwelling on interactive-ish areas? | — | Complex; unpredictable; deferred |

Unchosen alternatives are documented in [ADR-0005](architecture/adr/0005-real-cursor-with-overlay-reticle.md); the `PointerBackend` trait leaves room for a future virtual-reticle mode.

**Arming UX (avoid cursor jump):** On entering `Tracking`, the pointer is **not** teleported immediately. The tracker waits for the first stable fixation (`Acquiring`, ≥ 250 ms); the real cursor moves with the **smoothed, calibration-mapped** gaze position from there. Because the user looks at where they want to go, the cursor jumps to their gaze point — that is expected — but the first jump is smoothed over ≤ 150 ms and no click can happen in the grace window.

## 3. Mapping pipeline

```
GazeSample (calibrated features)
   │ regressor f_d → (u, v) on display d
   ▼
Screen coords (logical px) ──► valid? inside display bounds? quality gates
   ▼
Fixation / saccade analysis (I-VT)
   │  saccade: freeze pointer at pre-saccade position until fixation begins
   ▼
Deadband (0.4°) ──► One-Euro smoothing ──► clamp to display rect
   ▼
PointerTarget { x, y, display_id, fixation, confidence }  @ ~30 Hz
```

### 3.1 Raw prediction

- `u, v = ScreenMapping.predict(features)` for the active calibrated display, then `x = rect.x + u·rect.w`, `y = rect.y + v·rect.h`.
- Clamp to `[rect.x, rect.x + rect.w − 1] × [rect.y, rect.y + rect.h − 1]`.
- If prediction lands far outside bounds (> 5% margin), treat as invalid sample (drop), not clamp (clamping hides calibration failure).
- Predictions from samples failing vision quality gates are dropped.

### 3.2 Fixation and saccade analysis

Use an **I-VT** (velocity-threshold) scheme on the calibrated gaze position expressed in degrees (converted via pixels-per-degree from the stored display geometry/viewing assumption, or directly in px with px thresholds derived from the calibration error: `1° ≈ 38 px` reference):

| Parameter | Default | Definition |
| --- | --- | --- |
| `saccade_velocity_deg_s` | 30 °/s | Gaze movement above this is a saccade |
| `saccade_min_disp_deg` | 2.0° | A displacement must also exceed this to classify as saccade (filters jitter) |
| `fixation_dispersion_deg` | 1.2° | Dispersion (max−min or RMS) below this over the window = fixation |
| `fixation_min_ms` | 120 ms | Window length for fixation qualification |

Behaviour:

- **During a saccade:** do not chase the pointer sample-by-sample. Hold the pointer at the last fixation position and let the saccade finish; when a new fixation is detected, transition the pointer to the new fixation's mean position over ≤ 150 ms (smoothed). This removes overshoot and mid-flight cursor motion.
- **During a fixation:** feed the smoothed sample into the tracker.
- **After an involuntary blink:** the frozen position is held; after reopen, wait `post_blink_reacquire_ms` (120 ms), then classify the resume as fixation or saccade using the pre-blink anchor. Saccades performed inside the blink are therefore absorbed as the new fixation.

### 3.3 Deadband and smoothing

- **Deadband:** if the new gaze position is within `deadband_deg` (0.4° ≈ 15 px at reference) of the current pointer position, keep the pointer still (hysteresis: apply movement only when outside the band; the pointer target stays, not drift). Prevents micro-jitter drift.
- **Smoothing:** **One-Euro filter** per axis on the pointer coordinates:

```
dx = (x - x_prev) * fps                       // derivative
edx = lowpass(dx, alpha(d_cutoff))            // smoothed derivative
cutoff = min_cutoff + beta * |edx|
alpha = 1 / (1 + (1/(2π·cutoff))·fps)
x_filtered = alpha*x + (1 - alpha)*x_prev
```

Defaults (30 fps): `min_cutoff = 1.0 Hz`, `beta = 0.01`, `d_cutoff = 1.0 Hz`. Fast movements (saccades) are handled by fixation logic, not by raising `beta`; `beta` only adds responsiveness within a fixation. Tune in M1; alternative Kalman filter behind `Smoother` trait.

- **Output rate:** pointer updates pushed to the OS on every tracker tick (≤ 30–60 Hz). Deduplicate: no OS move if the target is within 1 px of the current cursor.

### 3.4 Jitter and latency budgets

- Fixation jitter RMS on a fixed target (human holding gaze, 1080p reference): ≤ 8 px; ideally ≤ 5 px.
- Gaze-change-to-pointer-settled: ≤ 150 ms p95 (includes saccade-completion and fixation detection).
- No continuous visible oscillation (deadband + smoothing).

## 4. Overlay specification

A separate transparent, click-through, always-on-top, non-focus-stealing window covering the calibrated display(s):

**Visual elements**

| Element | Spec | Notes |
| --- | --- | --- |
| Reticle | 24–32 px ring or subtle crosshair at the gaze pointer; colour adapts to background (light/dark) | Always visible in `Tracking`; hidden in `Paused` (or dimmed) |
| Dwell ring | Arc around the reticle filling 0→100% over `dwell_ms`; centered at the dwell anchor | Ring appears only when dwell starts (fixation stable), not on every hover |
| Clicks flash | 150 ms ring pulse at click position | Confirms click visually |
| State chip | Small text/icon near the reticle or screen corner: "Eyes armed · tracking", "Looking for face…", "Low light", "Release keys", "Tracking seems off — recalibrate?", "Mouse override" | Configurable position; never steals focus; auto-fades |
| Arm indicator | Brief large-but-dim HUD cue for 600 ms at arm and at disarm ("Eyes active" / "Off") | Optional sound cue (off by default) |
| Blink-ignored hint | Brief "not settled" cue (optional, default off) | Quality hint |

**Window rules**

- Click-through: Windows `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`; macOS `ignoresMouseEvents = true`, non-activating `NSPanel` with `canJoinAllSpaces` / `fullScreenAuxiliary`; X11 override-redirect with input shape empty.
- Never focused; never in taskbar/Dock/Alt-Tab; excluded from screenshots/screen-recording where the platform supports it (Windows `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`, macOS `sharingType = .none`) — optional, default on for privacy.
- Topmost above normal windows; on macOS use a level that floats above full-screen spaces only when the active display is not showing protected content (e.g., DRM video) — if overlay cannot draw over exclusive/full-screen apps, tracking still works but the user gets no reticle; HUD warning suggests windowed mode? Simpler: allow armed tracking; overlay attempts; games/DRM out of scope.
- Multi-monitor: one overlay window per display (or a single virtual-desktop spanning window) positioned on calibrated displays; DPI-aware; follows display hot-plug events (on layout change → disarm).
- Rendering budget: updates ≤ 30 Hz, minimal DOM/paint; never block the Rust hot path; if the UI process hangs, overlay stops updating but input logic continues (overlay is feedback, not control).

**Calibration UI** (not the overlay) is a normal focused window in the webview: displays the dot sequence, instructions, preview/quality hints, and result — see [03 § 3](03-calibration.md#3-calibration-protocol-ux-and-timing).

## 5. Click injection

- **API:** `PointerBackend::click(button)` performs an **atomic tap**: button-down then button-up separated by `tap_hold_ms` (default 35 ms; range 20–80), at the current cursor coordinates. No held state exists between events (no stuck buttons on crash/disarm). Drag-and-drop is out of scope v1.
- **Coordinate correctness:** the injector sends a pointer-move to the final click target (if not already there, ≤ 1 px tolerance) immediately before the tap, within the same tick, so the click lands at the intended location.
- **Guards:** every click passes `InjectionPermit` ([01 § 10](01-architecture.md#10-failure-containment-rules), [04 § 6](04-blink-and-intent.md#6-click-arbitration-rules-guard-stack)): current epoch, `Tracking`, grace elapsed, no chord modifier physically down, cooldown, fresh pointer target. The injector is the only module that calls OS click APIs.
- **Foreground change:** if the foreground window changes between gesture start and emission, the pending click is canceled (the target may no longer be under the cursor). A new gesture is required.
- **Double-click:** OS-level double-click happens if the user performs two clicks within the system double-click time (typically 500 ms); our `click_cooldown_ms = 400` plus the re-arm rule (movement ≥ 2° or new fixation) makes accidental double-clicks unlikely; deliberate double-click is possible by two separate dwell/blink gestures (may require turning cooldown down to 300 ms in advanced settings).
- **Right click:** off by default; optional wink gesture ([04 § 4](04-blink-and-intent.md#4-blink-taxonomy-and-decision-table)); injected as right-button tap with the same guards.
- **Never:** synthetic keyboard input, drag state, scroll events, or clicks while disarmed/paused. (Future gestures get their own docs.)

## 6. Coexistence with physical mouse and keyboard

| Input | Policy (default) | Config |
| --- | --- | --- |
| **Physical mouse / touchpad movement** | If the OS cursor is moved by a source other than Heimdall by > `mouse_preempt_px` (15 px) while in `Tracking`: pause gaze pointer control for `mouse_preempt_cooldown_ms` (1500 ms), show "Mouse override" hint, keep session armed. Pointer follows the physical mouse while overridden. Resume gaze control after the cooldown if the mouse is idle. Any pending dwell/blink is canceled. | `mouse_preempt_px`, `mouse_preempt_cooldown_ms`, `mouse_override = "suspend" | "disarm" | "ignore"` |
| **Physical mouse click** | Same as movement: preempt + cancel pending gesture; the physical click proceeds untouched. | — |
| **Keyboard typing** | Does not disturb tracking. An `Esc` key press disarms (consumed). Chord re-press disarms. Other keys unaffected. | — |
| **Scrolling (wheel)** | Physical wheel → preempt like mouse movement. | — |
| **Touch input** | Treated like mouse (movement/click preempt). | — |

**Why preempt instead of ignore:** the OS has one cursor; if both Heimdall and the user move it, they fight. A short suspend is predictable. A mouse move does **not** disarm — the user may want to use the mouse briefly and then return to gaze.

## 7. Interaction state machine (pointer + guards)

The intent FSM is in [04 § 7](04-blink-and-intent.md#7-state-machine-intentengine). This section specifies tracker-side behaviour per state:

| State | Pointer behaviour | Overlay | Guards / notes |
| --- | --- | --- | --- |
| `Searching` | No movement; retains last position | Reticle hidden; "Looking for face…" chip in `Paused` | No clicks |
| `Acquiring` | After first valid sample cluster, move to its smoothed position over ≤ 150 ms; then follow | Reticle appears | Dwell timers not started; clicks blocked until 250 ms valid |
| `Hovering` | Follow fixation positions through deadband+smoothing; saccade → hold then glide | Reticle; dwell ring hidden | Saccade/head-motion checks |
| `Dwell` | Same; anchor fixed at fixation point; no chasing jitter | Dwell ring fills | Cancel/pause rules [04 § 5](04-blink-and-intent.md#5-dwell-gesture) |
| `BlinkPending` | Pointer frozen at closure-onset target | Reticle dims; closure animation optional | Post-blink reacquire delay |
| `Cooldown` | Pointer locked at click point for first 150 ms, then follows again | Click flash | No clicks; re-arm rule |
| Mouse override | Pointer driven by physical mouse; gaze predictions ignored (not applied) | "Mouse override" chip | Session stays armed; no clicks from gaze |

**Foreground/app change guard:** the platform layer notifies the Controller/tracker of foreground-window changes (Windows `SetWinEventHook` EVENT_SYSTEM_FOREGROUND, macOS `NSWorkspace` notifications, X11 `_NET_ACTIVE_WINDOW` property changes). On change while armed: cancel dwell/blink; require a fresh fixation (Acquiring-like 120 ms settle) before new gestures. Does not disarm.

## 8. Disarm behaviour

1. No further pointer movement or clicks (guards fail immediately via epoch/state).
2. Pending gesture timers are cancelled; no click is emitted after the disarm event even if the gesture completed in the same tick (disarm wins — [01 § 10](01-architecture.md#10-failure-containment-rules)).
3. The OS cursor stays where it is (no synthetic motion, no "restore" to the pre-arm position — restoring would be surprising and could confuse drags in target apps; future option in settings, off by default).
4. Overlay disappears; tray icon returns to idle; camera closes ([05 § 8](05-activation-and-hotkeys.md#8-disarm-triggers-and-precedence)).
5. Physical mouse behaviour is untouched throughout.

## 9. Precision and target-size guidance

- System tuning target: comfortable clicks on targets **≥ 48 px** with dwell or long blink; **96 px** is the benchmark target for acceptance (≥ 90% hit rate).
- For smaller targets (< 32 px), the product guidance is:
  - sit closer to the calibrated posture, settle gaze before blinking (pre-blink spatial guard already discards mid-saccade blinks),
  - use dwell to let the cursor settle,
  - use OS/UI zoom or keyboard navigation when possible.
- **Future (M5):** precision mode (temporary gain reduction/precision reticle on an extra gesture or hold), target snapping/magnetic cursor (risky; needs research), magnification lens near the reticle. Not v1.
- Optional "slow cursor" setting: scale gaze displacement around the current fixation to reduce overshoot for users who need it; disabled by default. (If implemented, it is a pure post-mapping gain in the tracker; specify in M1 experiments — default off in v1.)

## 10. Multi-display pointer rules

- Only calibrated displays can host the pointer ([03 § 4.3](03-calibration.md#43-per-display-calibration-and-multi-monitor)); gaze predictions for each calibrated display are scored; the active display switches with 300 ms hysteresis and never during a gesture.
- Overlay windows exist on calibrated displays; the reticle shows only on the active display.
- Pointer coordinates are clamped to the active display's rect; crossing to another monitor happens via display selection, not edge-dwell (v1).
- Mixed DPI: all tracker coordinates are logical; injector converts to platform coordinate units via the display adapter ([07 § 6](07-platform-integration.md#6-coordinate-systems-and-displays)).

## 11. Out of scope for v1 (future interaction ideas)

Drag-and-drop, scrolling by gaze at screen edge, gaze typing, radial/menu gestures, precision zoom, per-app profiles, gesture customization beyond left/right click, sticky click/hold.

## 12. Acceptance tests

| Test | Criterion |
| --- | --- |
| Synthetic gaze streams through tracker | Saccade hold → glide behaviour matches spec; pointer never overshoots source by > 20% during a fixation; deadband keeps pointer still for ±0.3° noise; One-Euro step response settles in ≤ 150 ms |
| Jitter | Replay of 5 participants holding fixation: RMS jitter ≤ 8 px (reference display), ≤ 5 px median |
| Latency | Injected synthetic step change in gaze → pointer settled: ≤ 150 ms p95 (pipeline timings) |
| Overlay click-through | Automated click-through probe (window at reticle hit-test) passes on every platform; overlay window never takes focus; excluded from capture where supported |
| Click coordinate | Gesture target vs injected coordinates: within 1.5°; pointer-move sent immediately before tap in same tick |
| Atomic tap | Every click injects exactly one down + one up, 20–80 ms apart; no held state across ticks; kill-process test shows no stuck button |
| Mouse preemption | Synthetic physical mouse move > 15 px cancels pending dwell, pauses gaze pointer for 1.5 s, session stays armed; physical click also preempts |
| Foreground change | Changing foreground during dwell/blink cancels the gesture; no click fired |
| Disarm | Disarm at any point → zero further injection (property test); cursor unchanged; overlay hidden; gestures canceled |
| Re-arm rule | After a click, gaze resting on the same spot never fires another click; moving ≥ 2° permits next dwell |
| Multi-display | Two calibrated displays: hysteresis prevents flapping; no display switch during dwell; coordinates correct across differing scale factors |
| Human acceptance (M2) | 96 px dwell target hit ≥ 90%; click location error median ≤ 1.5°; "cursor feels controllable" rating ≥ 4/5 (median) in n≥5 pilot |
