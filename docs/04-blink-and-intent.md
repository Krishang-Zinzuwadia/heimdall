# 04 — Blink & Intent

## 1. Problem statement

Looking is not clicking. A person blinks involuntarily roughly 15–20 times per minute; ordinary blinks last about 80–400 ms and sometimes occur in quick doublets. If a blink clicked, the Midas-touch problem would make the system unusable and dangerous.

The intent subsystem decides **when a click is meant**:

- The session is already gated by explicit activation ([05](05-activation-and-hotkeys.md)) — this eliminates clicks while the user is just working normally.
- Inside an armed session, clicks require either a deliberate **long blink** or a deliberate **dwell**, passing spatial and temporal guards.
- Involuntary blinks never click, and every guard is biased toward *missing* a click rather than firing a false one.

## 2. Signals

Two per-eye signals from the vision pipeline ([02 § 3.7](02-gaze-estimation.md#37-blink-signal-summary)):

- **Blendshape blink score** `b_L, b_R ∈ [0,1]` (ARKit-style `eyeBlinkLeft/Right` channels from a blendshape ONNX model when available; 0 = open, 1 = closed). Preferred when available: smooth, robust to landmark noise, separates partial closures.
- **Geometric EAR** per eye from eye-contour landmarks:

```
EAR = (||p_top1 − p_bottom1|| + ||p_top2 − p_bottom2||) / (2 · ||p_left − p_right||)
```

**Why both:** blendshape models are person-independent-ish but may be unavailable with a pure-ONNX landmark stack; EAR is simple and works everywhere but needs a per-user open-eye baseline. The detector can use either (`signal_source: "blendshape" | "ear" | "both"`); if both exist, use blendshape for the primary score and EAR as a consistency check (if they disagree strongly for > 300 ms, mark eye observations unreliable).

**Per-user baseline:** at the start of each armed session (and during blink setup, § 8), measure the user's open-eye EAR (`EAR_open`, median of open frames over the first 1 s of valid tracking) and blendshape open level (should be ≈ 0). Closed baselines (`EAR_closed`) are learned during the blink setup routine; defaults: `EAR_closed ≈ 0.55 × EAR_open` if unknown.

## 3. Per-eye closure detector

Per eye, a hysteresis state machine sampled at 30 fps (±33 ms resolution):

```
OPEN ──(close condition)──► CLOSED ──(open condition)──► OPEN
```

**Close condition (both required):**
- `blendshape`: `b > close_threshold` (default 0.55) **or** `ear`: `EAR < EAR_open × 0.72`
- sustained for ≥ 1 frame (33 ms) — single-frame glitches are ignored

**Open condition:**
- `blendshape`: `b < open_threshold` (default 0.30) **or** `ear`: `EAR > EAR_open × 0.85`
- sustained for ≥ 1 frame

**Hysteresis gap** (0.30–0.55 / 0.72–0.85 × baseline) prevents flicker for partially open eyes.

**Emitted closure episode:**

```rust
pub struct EyeClosure {
    pub epoch: u64,
    pub eye: Eye,                 // Left | Right
    pub start_ms: u64,            // timestamp of first closed frame (back-dated by interpolation)
    pub end_ms: Option<u64>,      // when reopened; None while closed
    pub duration_ms: Option<u32>, // refined duration when ended
    pub peak_score: f32,
    pub state: ClosureState,      // Closed | Open
}
```

- **Interpolation:** refine start/end by linear interpolation of the score crossing the threshold between the last open and first closed frames (reduces quantisation error at 30 fps to ~±16 ms).
- **Gap joining:** two closures of the same eye separated by an open gap < `join_gap_ms` (default 120 ms; frames where the score never fell below open threshold) are merged into one episode (handles flicker during a long blink).
- **Latency:** closure is reported to the intent engine within ≤ 2 frames (67 ms) of the true start; reopen/end within ≤ 2 frames.

**Both-eyes vs wink classification** when an episode ends: compare the two eyes' episodes:

- **Both-eye blink:** overlap ≥ 60% of the longer closure and both durations within 150 ms of each other (or one eye's episode fully overlaps the other's).
- **Wink:** one eye closed while the other stays open (open for ≥ 80% of the episode, never crosses its close threshold); minimum wink duration 350 ms.
- **Microwink/unclear:** anything else → treated as involuntary blink (no action).

## 4. Blink taxonomy and decision table

All thresholds are per-user after blink setup (§ 8); defaults below.

| Class | Definition (default) | Action in `Tracking` |
| --- | --- | --- |
| **Involuntary blink** | Both eyes, duration < `intent_blink_min_ms` (450 ms) | No click. Pointer frozen during closure; dwell continues (paused during closure, resumed on consistent reopen). |
| **Involuntary doublet** | Two involuntary closures, gap < 250 ms | No click. Treated as one longer disturbance for pointer freeze; never coalesced into an intent blink. |
| **Reflex / long involuntary** | 400–450 ms (edge zone) | No click; timer quality flag. Threshold tuned per user so their natural long blinks stay below `intent_blink_min_ms`. |
| **Intentional long blink** | Both eyes, `intent_blink_min_ms ≤ duration ≤ intent_blink_max_ms` (450–1200 ms), spatial guard passes (§ 6.2) | **Left click** at frozen gaze point. |
| **Intentional double long blink** | Two intentional-range closures separated by a 250–900 ms gap | Reserved, not used in v1 (OS double-click comes from two separate clicks; deliberate double *blink* is not mapped by default). Configurable future gesture. |
| **Wink** | One eye closed ≥ 350 ms (350–1000 ms), other open, and user passed wink setup test | Optional **right click** if `right_click = "wink"`; otherwise no action. |
| **Prolonged closure** | Both eyes closed > `intent_blink_max_ms` (1200 ms) | Not a click. Enter `Paused`-like "eyes resting" state: pointer frozen, no clicks; resume on reopen with reacquire delay; if closure > 5 s show "Eyes closed — session still active" hint. |
| **Asymmetric / noisy closure** | Neither both-eye nor clean wink | No action; quality flag. |

**Note on double-long-blink:** not enabled by default because two long blinks are effortful and can be produced accidentally after a long blink followed by a natural blink. If needed later, require the second closure to be intentional-range and within 2.0 s while gaze stays within 1.5°.

**Threshold personalisation:** every user's comfortable intentional closure duration differs. Blink setup measures it (default target band: user's learned `T_intent` ± tolerance):
- `intent_blink_min_ms` = max(350, min(700, user's comfortable long-blink duration − 150 ms)) — clamped so it stays above the user's natural long-blink percentile (P99 involuntary duration + 60 ms safety gap).
- If the user cannot produce clean separation (their natural blinks overlap intentional durations), fall back to **dwell-only clicks** for that user, with a clear explanation. Never force a threshold that produces false clicks.

## 5. Dwell gesture

Dwell is the always-available, movement-based click path. Parameters:

| Parameter | Default | Notes |
| --- | --- | --- |
| `dwell_ms` | 700 | Configurable 400–1200; shown as a progress ring under the reticle |
| `dwell_radius_deg` | 1.5 | Gaze must stay within this radius of the dwell anchor point |
| `dwell_cancel_grace_ms` | 150 | Leaving the radius for longer than this cancels the timer |
| `dwell_pause_on_blink` | true | Involuntary blink (both eyes, < `intent_blink_min_ms`) pauses the timer and freezes the anchor; timer resumes after reopen if the gaze reacquires within the radius within `post_blink_reacquire_ms + 300 ms`; otherwise cancels |
| `dwell_cancel_on_saccade` | true | A saccade-like displacement (> `rearm_move_deg` within 100 ms) cancels immediately |
| `dwell_max_pauses` | 2 | More than 2 pauses within one dwell cancels (keeps it deliberate) |
| `dwell_rearm_rule` | — | After a click, the next dwell requires the gaze to move ≥ `rearm_move_deg` (2.0°) away from the clicked point (and settle again), preventing repeat-firing while resting on a small target |
| `dwell_ignore_grace_ms` | 250 | No dwell may complete within the first `arm_grace_ms` (400 ms) or within 250 ms after arming/target change; also requires `gaze_valid_required_ms` |

**Anchor:** the anchor point is set when the gaze enters a stable fixation (dispersion within `dwell_radius_deg` over 120 ms). The reticle's dwell ring fills around the anchor; the ring is cancelled if the user moves beyond the radius. The click coordinate is the **smoothed pointer position at completion** (not the raw sample), and must be within the radius of the anchor.

**Why dwell radius rather than OS hit-target:** we do not know the target's bounds; radius-based dwell is predictable (a "gaze button") and does not depend on window hit-testing. The user learns that holding still anywhere makes the ring fill.

## 6. Click arbitration rules (guard stack)

A click request is produced by the intent engine only when **all** applicable conditions hold. The injector re-checks the injection permit ([01 § 10](01-architecture.md#10-failure-containment-rules)).

### 6.1 Global guards (every click)

1. Controller state == `Tracking` and `epoch` is current.
2. Chord modifiers are **not physically held** (see [05 § 6.4](05-activation-and-hotkeys.md#64-chord-release-and-modifier-leak)) and the `arm_grace_ms` window has elapsed.
3. `gaze_valid_required_ms` (250 ms) of continuous valid tracking has elapsed since tracking became valid.
4. Not in `Paused` / `Searching` / `Calibrating`; no pending display switch; foreground window has not changed during the gesture (session foreground change cancels pending clicks and demands a fresh fixation).
5. Not during a saccade-like displacement, head motion, or low-quality frame.
6. Not during `Cooldown` (400 ms after the previous click).
7. The pointer target sample is fresh (≤ 100 ms old).

### 6.2 Blink-click spatial guard

Long-blink clicks are evaluated against the gaze **at closure onset** (the eye-closure moment; gaze samples during closure are invalid). A blink click is allowed only if:

- the last **3 valid gaze samples before closure** are mutually within 1.5° of their median (stable fixation — not mid-saccade),
- the frozen pointer position is within the calibrated display bounds,
- the blink was the first gesture event since entering `Hovering` (no simultaneous dwell completion: if the dwell timer is ≥ 90% complete, prefer the dwell and convert the blink to "no-op" — one click, not two),
- closure onset is at least `click_cooldown_ms` after the last click and at least `rearm_move_deg` away from the last clicked point OR a new fixation has occurred since the last click (same re-arm rule as dwell).

If the spatial guard fails (e.g., the blink began during a saccade), the long blink is discarded as an ambiguous closure; HUD may briefly show "blink ignored — gaze not settled" (quality hint, configurable).

### 6.3 Gesture precedence

- **Dwell completing within the blink:** if closure starts when dwell progress ≥ 90%, dwell fires and the blink is ignored (prevents double clicks from "dwell then blink to confirm").
- **Blink completing while dwell is in progress:** an intentional long blink fires immediately as a click (clicks at closure end) and cancels the dwell timer (cooldown starts).
- **Wink while both-eye blink pending:** classify on completion; a clean wink does not produce a left click.
- **Right click** applies the same global + spatial guards; it uses the optional wink gesture or is disabled (`right_click = "off"` default).

### 6.4 Click emission timing

- Dwell: click request emitted on the first frame where `elapsed ≥ dwell_ms` and guards hold.
- Blink: click request emitted on the closure-end event (reopen) for the intentional blink (duration measured then) — latency = `intent_blink_min_ms` (inherent to the gesture) + ≤ 2 frames detection. The pointer coordinate is the frozen on-screen position from closure onset.
- After emission: state → `Cooldown` (400 ms), pointer frozen in place; HUD flashes a click ring; cooldown end requires re-arm rule for the next dwell/blink.

## 7. State machine (IntentEngine)

```
                 ┌─────────────┐
   no face ─────►│  Searching  │
                 └──────┬──────┘
                        │ valid samples ≥ gaze_valid_required_ms
                        ▼
                 ┌─────────────┐   unstable / face lost
     ┌──────────►│  Acquiring  │◄──────────────┐
     │           └──────┬──────┘               │
     │                  ▼                      │
     │           ┌─────────────┐  closure begins│
     │           │  Hovering   ├───────────────┐│
     │           └──┬───────┬──┘               ││
     │  dwell start │       │ dwell canceled   ▼│
     │              ▼       └──────────►┌──────────────┐
     │       ┌─────────────┐            │ BlinkPending │
     │       │    Dwell    │            │ (pointer     │
     │       └──────┬──────┘            │  frozen)     │
     │  dwell done  │                   └──┬───────┬───┘
     │              │        reopen:        │       │ intentional
     │              │        not intent     │       │ (spatial guard ok)
     ▼              ▼                      ▼       ▼
  (Cooldown) ◄── click request ◄── (Cooldown)  click request
     │                                             
     └── cooldown elapsed + re-arm satisfied ──► Hovering
```

| State | Entry action | Exits |
| --- | --- | --- |
| `Searching` | pointer frozen; no clicks | first valid sample stream → `Acquiring` |
| `Acquiring` | pointer allowed to settle at first stable position (no movement chase of initial jump); timers start | valid for 250 ms → `Hovering`; face loss → `Searching` |
| `Hovering` | fixations computed; dwell anchor/radius evaluated; blink detector evaluated | stable fixation ≥ 120 ms → `Dwell`; closure begins → `BlinkPending`; face loss → `Searching` |
| `Dwell` | ring progress; pause on involuntary blink; cancel on leave/saccade/foreground change | timer complete + guards → click request → `Cooldown`; closure begins → `BlinkPending` (dwell suspended; resumes or canceled per precedence § 6.3); leave radius → `Hovering` |
| `BlinkPending` | pointer frozen at closure-onset target; closure timeline measured | closure end + both-eye intentional + guard → click request → `Cooldown`; closure end + not intentional → resume prev state (`Hovering`/`Dwell`); closure > 1200 ms → `BlinkPending` persists as "eyes resting" until reopen (then `Acquiring`); face loss → `Searching` |
| `Cooldown` | 400 ms timer; no clicks; HUD click flash | timer elapsed AND (moved ≥ rearm deg OR new fixation) → `Hovering`; face loss → `Searching` |

## 8. Per-user blink setup

A short guided routine (first session and whenever the user chooses "Retune blink") produces `intent-profile`:

1. **Baseline (5 s):** look at a dot, blink normally; measure natural blink count, duration distribution (median/P95/P99), both-eye vs asymmetric, and `EAR_open`. If the user blinks far more (e.g., dry eyes) than typical, the thresholds widen and we consider dwell-only.
2. **Long-blink practice (3 trials):** instructed: "close both eyes firmly until the ring fills, then open" — target 500–800 ms on screen. Measure achieved durations; if the user naturally produces e.g. 300 ms max, suggest dwell-only or lower the threshold (clamped ≥ 350 ms and ≥ P99 natural + 60 ms).
3. **Wink test (optional, only if user wants right-click):** 3 winked trials; check clean single-eye closures; if fails, right-click stays off and explains dwell-only right-click is not available in v1.
4. Store `intent.json.enc` with thresholds, baselines, and test statistics; re-run prompt if the user's natural blink baseline shifts dramatically (e.g., measured session-long closure rate > 3× baseline → HUD hint "Blinking looks different today — retune?").

The setup uses the camera only in an active calibration/setup session (same privacy gate; it disarms after).

## 9. False-positive and safety analysis

| Hazard | Frequency without guards | Guard |
| --- | --- | --- |
| Normal blink clicks | ~15–20/min | Duration threshold ≥ 450 ms; involuntary distribution measured; arm-gating already limits exposure to armed time |
| Double-blink misread as long blink | low | Coalescing rule: two closures with gap < 250 ms are a doublet, never merged; intent requires single continuous closure |
| Dry-eye / screen-staring long closures | user-dependent | Needed for intent; hence minimum 450 ms; the pause-on-blink behaviour of dwell means most users can use dwell only. If a user's natural closures are long, setup directs them to dwell-only |
| Blink mid-saccade clicks wrongly | common | Pre-blink spatial guard (3 samples within 1.5°), closure-onset freeze, post-blink reacquire delay |
| Dwell firing while user reads/rests | moderate | 700 ms dwell + re-arm rule + radius + cancel on movement; arm-gated; cooldown |
| Repeat clicks on one target | moderate | Re-arm requires moving ≥ 2° or new fixation after cooldown |
| Ctrl+click / Shift+click modifier leak | — | Guard: chord modifiers physically up before any click; injector re-checks ([05 § 6.4](05-activation-and-hotkeys.md#64-chord-release-and-modifier-leak)) |
| Click as window moves / app switches | moderate | Cancel pending dwell/blink on foreground-window change; require fixation; clicks are issued at current coordinates with no retry |
| Pointer moving at click time | moderate | Click coordinate = settled, smoothed position within anchor radius; ignore saccade-like motion |
| User closes eyes to rest | occasional | Prolonged closure > 1200 ms is never a click; state waits for reopen and reacquires |

**Targets:** false clicks ≤ 0.2/min while in `Tracking`; ≤ 1 per 5-minute session; intentional-blink recall ≥ 95% (misses are acceptable, false clicks are not).

## 10. Configuration (all per-user override-able)

```toml
[intent]
signal_source = "auto"          # auto | blendshape | ear
# eye closure (overridden by intent profile after setup)
close_threshold = 0.55          # blendshape; or EAR < ear_close_ratio * baseline
open_threshold = 0.30
ear_close_ratio = 0.72
ear_open_ratio = 0.85
join_gap_ms = 120
bypass_setup = false            # advanced: use defaults without blink setup (wink disabled)

# gestures
dwell_ms = 700                  # 400..1200
dwell_radius_deg = 1.5
dwell_cancel_grace_ms = 150
dwell_pause_on_blink = true
dwell_max_pauses = 2
intent_blink_min_ms = 450       # refined by setup (clamped 350..700)
intent_blink_max_ms = 1200
wink_min_ms = 350
right_click = "off"             # off | wink
click_cooldown_ms = 400
rearm_move_deg = 2.0
post_blink_reacquire_ms = 120
pre_blink_cluster_n = 3
pre_blink_cluster_radius_deg = 1.5
```

## 11. Acceptance tests

| Test | Criterion |
| --- | --- |
| Scripted closure timelines (synthetic) | All taxonomy classes classified per § 4 decision table; edge cases at 449/450/451 ms and 1199/1200/1201 ms |
| Natural-blink replay corpus (participants instructed to blink normally while looking at a dot, no clicking attempt) | Zero click requests in 10 min of replay per participant; `intent_blink_min_ms` correctly above P99 of natural durations |
| Intentional-blink scripted trials (≥ 30 per participant) | Recall ≥ 95%; emitted click coordinates within 1.5° of the target point; zero double emissions |
| Mid-saccade long blink | Spatial guard suppresses click |
| Dwell timing: synthetic + human | Completion at 700 ms ± 67 ms; cancel on move > radius + grace; pause/resume through natural blink; re-arm requires movement |
| Foreground change during dwell/blink | Pending gesture cancelled; no click request |
| Precedence: dwell ≥ 90% + blink start | Exactly one click (dwell) |
| Both-eye vs wink classifier | ≥ 98% on scripted clean blink/clean wink samples; asymmetric noisy closures → no action |
| Setup routine | Produces thresholds; if blink profile overlap is too high → returns dwell-only recommendation |
| Property test (random streams) | No `ClickIntent` event unless all § 6.1 guards hold; no click while `Paused` or before grace period; no click within cooldown |
| Human acceptance (M2) | False clicks ≤ 0.2/min; dwell hit ≥ 90% on 96 px targets; blink click recall ≥ 95% |

## 12. Open questions

1. Blendshape availability in production stack: if pure-ONNX landmarks are chosen, do we port the blendshape model or rely on EAR + personal thresholds? Decide in M0 bake-off.
2. Is `intent_blink_min_ms` at 450 ms too low for some users? The setup routine addresses this; also gather real distributions in the M2 study (aim: false clicks and effort trade-off).
3. Should an intentional long blink also cancel a running dwell, or be swallowed if dwell ≥ 90%? Decided: precedence § 6.3; validate in study.
4. Should there be an "eyes resting" auto-pause vs auto-disarm after prolonged closure (e.g., > 10 s)? v1: pause + hint, disarm only via face-lost timeout or user action; validate.
5. Is "wink for right click" learnable by enough users to be worth shipping? Optional experiment in M2; default off.
