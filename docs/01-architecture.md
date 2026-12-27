# 01 — Architecture

## 1. Architectural goals

| Attribute | Requirement |
| --- | --- |
| **Latency** | Gaze-to-pointer ≤ 150 ms p95; arm-to-ready ≤ 600 ms p95 ([08](08-latency-and-performance.md)) |
| **Safety** | No input injection unless fully armed with current epoch, chord released, and guards satisfied |
| **Privacy** | Camera handle exists only while a session is active; frames never persisted by default |
| **Portability** | One core; small platform adapter layer per OS ([07](07-platform-integration.md)) |
| **Testability** | FSMs, tracker, calibration and intent logic run deterministically on replayed data with no hardware |
| **Crash safety** | Clicks are atomic taps; disarm always releases injector state before closing the camera |
| **Resource use** | Runs on CPU-only laptops at 30 fps within budgets ([08](08-latency-and-performance.md)) |

## 2. Tech stack

- **Shell:** Tauri 2 (Rust host + system webview for settings, calibration, and overlay UI).
- **Core (Rust, workspace crates):**
  - `heimdall-core` — domain types, FSMs, tracker math, smoothing, calibration regressor, intent logic. Pure, no I/O.
  - `heimdall-config` — config schema (TOML), validation, paths, profile storage (encrypted via OS keystore).
  - `heimdall-vision` — camera capture, inference via ONNX Runtime (`ort`), model manifest, preprocessing/postprocessing. Implements traits defined in `heimdall-core`.
  - `heimdall-platform` — hotkey listeners, pointer/click injection, overlay window glue, display enumeration, permissions detection; one module per OS behind traits.
  - `heimdall-app` — wiring, controller orchestration, IPC/CLI, tray, logging.
- **Frontend (TypeScript + React):** calibration wizard, settings, first-run permissions wizard, overlay HUD (transparent, click-through).
- **Research & benchmark tooling (Rust workspace crate, not shipped in the installer):** `heimdall-research` — recording and replay tools, model bake-off/benchmark binaries, metrics report generation, calibration/MLP fitting experiments; shares `heimdall-core`/`heimdall-vision` (so `ort` + `nokhwa` are used identically). No Python and no second runtime.
- **Why Tauri/Rust:** small binaries, native access to camera/input APIs, no Chromium runtime, one language for the entire core and tooling (the webview UI is the only non-Rust layer), and a clean separation between hot path (Rust) and UI. See [ADR-0001](architecture/adr/0001-cross-platform-tauri-rust-shell.md).

**Hot-path rule:** the per-frame pipeline (capture → inference → tracker → intent → injector) runs entirely in Rust and never crosses into the webview. The overlay receives throttled state updates (~30 Hz) over a one-way channel; UI cannot block a frame, and a dead UI never blocks input safety.

## 3. Components

```
                         ┌──────────────────────────────────────────────┐
   keyboard events ─────►│  HotkeyService      (platform adapter)       │
                         └───────┬──────────────────────────────────────┘
                                 │ ChordPressed / ChordReleased / ChordCanceled
                         ┌───────▼──────────────────────────────────────┐
                         │  Controller  (activation FSM, session epoch) │
                         └─┬──────┬───────────────┬────────────────┬───┘
                           │      │               │                │
                     arm/disarm   │ commands      │ state/status   │ config
                           │      │               │                │
                    ┌──────▼──┐ ┌─▼───────────┐ ┌─▼──────────┐ ┌───▼────────┐
                    │ Camera  │ │ Vision      │ │ Overlay    │ │ Config /   │
                    │ Service │ │ Pipeline    │ │ Bridge     │ │ Calibration│
                    │ (open/  │ │ (face,      │ │ (reticle,  │ │ Manager    │
                    │  close) │ │  landmarks, │ │  HUD)      │ │ (profiles) │
                    └────┬────┘ │  gaze,      │ └────────────┘ └───┬────────┘
                         │      │  blink)     │                     │
                         ▼      └──┬──────────┘                     │
                    frames          │ GazeSample (per frame)         │
                                    ▼                                │
                         ┌──────────────────────────┐               │
                         │ Tracker                  │◄──────────────┘
                         │ calibration → pointer px │  regressor
                         │ smoothing, fixation      │
                         │ (also: mouse preemption) │
                         └───────────┬──────────────┘
                                     │ PointerTarget@30Hz
                                     ▼
                         ┌──────────────────────────┐   click/right-click
                         │ IntentEngine (FSM)       │──────────────┐
                         │ dwell, blink intent      │              ▼
                         └──────────────────────────┘        ┌──────────────┐
                                                             │ Injector     │
                                                             │ (platform)   │
                                                             └──────────────┘
```

### Component responsibilities

| Component | Responsibility | Must not |
| --- | --- | --- |
| **HotkeyService** | Detect configured chord, track physical modifier state, suppress Win/Super start menu when the chord is a Win chord, cancel candidate if a third key is pressed | Inject pointer input, open camera |
| **Controller** | Own the activation FSM, session epoch, arm/disarm sequencing, lifecycle reactions (lock, sleep, camera unplug, display change), fault handling | Do image processing |
| **Camera Service** | Open/close the capture device, settings (resolution, fps, buffering), produce latest-frame slot with monotonic timestamps | Own policy about when to be open |
| **Vision Pipeline** | Face detect → landmarks/blendshapes → head pose → gaze vector → per-frame feature vector + blink signal; rejects unusable frames | Know about calibration or cursor |
| **Calibration Manager** | Store/load profiles; fit regressor from collected samples; validate; detect invalidation; export/delete | Move the pointer |
| **Tracker** | Map features → calibrated screen coords → filter/smooth → fixation state → `PointerTarget`; detect physical mouse preemption | Inject clicks |
| **IntentEngine** | Consume `PointerTarget` + blink events; run dwell and blink gesture FSM; emit `ClickRequest` | Inject directly |
| **Injector** | Perform cursor moves and atomic clicks via OS APIs; enforce modifier-leak guard with Controller/HotkeyService's physical key state | Decide intent |
| **Overlay Bridge** | Push reticle/dwell/state to the click-through overlay window | Receive mouse input or steal focus |
| **Config/Profile store** | Read/validate TOML config; persist calibration blobs; OS-keystore encryption | Hold camera frames |
| **CLI/IPC** | Local-only commands (`toggle`, `arm`, `disarm`, `status`, `recalibrate`, `calibrate`) for external triggers and tests | Accept remote connections |

## 4. Data flow and contracts

### 4.1 Frame pipeline

| Stage | Input | Output | Notes |
| --- | --- | --- | --- |
| Capture | camera device | `Frame { index, ts_mono, epoch, width, height, rgb/yuv }` | Drop-oldest slot; zero queueing |
| Face detect | `Frame` | `FaceBox` (+ landmarks ROI) | May run every frame or every N frames with tracking; chosen by perf mode |
| Landmarks | `Frame` + `FaceBox` | `FaceObservation` (478-pt-equivalent landmarks, eye contours, iris, 52 blendshape scores, face box) | Pick largest/centered face; reject if multiple ambiguous |
| Head pose | landmarks | `HeadPose { yaw, pitch, roll }` | SolvePnP or landmark regression; used as feature + gating |
| Gaze model | face crop + normalization | `GazeVector { yaw, pitch }` + raw softmax/bin outputs | Model-specific preprocessing encapsulated per model |
| Fusion | above | `GazeSample` (see below) | Frame dropped if face missing, low light, blur, or eyes closed for gaze |
| Tracker | `GazeSample` + regressor | `PointerTarget { screen_x, screen_y, display_id, confidence, fixation }` | Epoch-checked |
| Intent | `PointerTarget`, closure timeline | `IntentEvent` (`DwellStarted/Progress/Canceled`, `ClickIntent{button}`, `BlinkGesture{...}`) | Epoch-checked |
| Inject | `IntentEvent`, `PointerTarget`, physical key state | OS cursor move / click | Final guard + atomic tap |

### 4.2 Core types (Rust sketch)

```rust
pub struct GazeSample {
    pub epoch: u64,
    pub frame_index: u64,
    pub ts_mono_ms: u64,          // monotonic capture timestamp
    pub gaze_yaw_deg: f32,        // model output, camera frame
    pub gaze_pitch_deg: f32,
    pub gaze_conf: f32,           // 0..1
    pub landmarks: LandmarkFeatures,
    pub head_pose: HeadPose,
    pub face_box_norm: [f32; 4],  // x, y, w, h in [0,1]
    pub blink: BlinkSample,       // per-eye scores, ear, state
    pub quality: FrameQuality,    // ok / low_light / blurry / face_partial
}

pub struct PointerTarget {
    pub epoch: u64,
    pub ts_mono_ms: u64,
    pub display_id: u32,
    pub x: f32,
    pub y: f32,                   // logical desktop coords
    pub confidence: f32,
    pub fixation: bool,
    pub source: PointerSource,    // Gaze | MouseOverride
}

pub enum IntentEvent {
    Dwell(DwellEvent),
    ClickIntent { epoch: u64, button: Button, gesture: GestureKind, ts_mono_ms: u64, target: (f32, f32) },
    GestureCanceled { reason: CancelReason },
}

pub enum SessionState { Disarmed, Arming, Calibrating, Tracking, Paused, Disarming, Fault }
```

### 4.3 Interfaces / seams

Traits let hardware and ML be swapped and tested:

```rust
pub trait GazeEstimator: Send {
    fn estimate(&mut self, frame: &Frame, face: &FaceObservation) -> Result<GazeVector, VisionError>;
    fn name(&self) -> &str;
}

pub trait BlinkDetector: Send {
    fn update(&mut self, obs: &FaceObservation, ts_ms: u64) -> BlinkSample;
}

pub trait ChordListener: Send {
    fn start(&mut self, chord: Chord, tx: Sender<ChordEvent>) -> Result<(), PlatformError>;
    fn physical_modifiers(&self) -> ModifierMask;   // queried by injector guard
}

pub trait PointerBackend: Send {
    fn move_pointer(&mut self, x: f32, y: f32, display_id: u32) -> Result<(), PlatformError>;
    fn click(&mut self, button: Button) -> Result<(), PlatformError>; // atomic down+up
    fn cursor_pos(&self) -> Option<(f32, f32)>;
}
```

## 5. Threading and concurrency

| Thread | Owns | Notes |
| --- | --- | --- |
| **Controller/Orchestrator** | Activation FSM, epoch, config | Single owner of session transitions. All arm/disarm requests funnel here via a command channel. |
| **Capture thread** | Camera handle | Writes into a `latest_frame` slot (mutex-protected 1-slot, drop-oldest). Blocks on device poll. On disarm command, closes device within ≤ 1 s. |
| **Inference worker** | Face/landmark/gaze/blink models | Pulls latest frame if `frame.index != last`; bounded work queue of 1 (never backlog). Drops frames if behind. |
| **Pipeline/tracker thread** | Tracker, IntentEngine, Injector call, OverlayBridge push | Consumes ordered `GazeSample`s and blink events; the only thread allowed to emit inputs. |
| **Hotkey thread** | OS hook/tap event loop | Emits chord events + keeps an atomic physical-modifier mask. Must never block; OS hooks have tight timeouts. |
| **UI thread (webview)** | Overlay + settings + calibration | Receives throttled state; sends commands (start calibration, save settings). No hot-path work. |
| **Tray thread** | Menu actions | Thin: sends commands to Controller. |

### Concurrency invariants

- **Epoch tag on everything.** Controller increments `epoch` on every transition into/out of `Tracking` (and on any pause/resume). Frames, samples, pointer targets, and intent events carry the epoch that created them. Every consumer discards mismatched epochs. Injector re-checks `epoch.is_current()` and `state == Tracking` immediately before any injection.
- **No unbounded queues anywhere on the hot path.** Latest-frame slot for capture; 1-deep handoff to tracker; overlay updates are conflated (keep newest).
- **Disarm ordering:** (1) Controller state → `Disarming` (guards immediately fail; no new clicks), (2) cancel pending intent/timers, (3) injector ensured idle (no held button), (4) overlay hidden, (5) capture stopped and device closed, (6) state → `Disarmed`, epoch increments. Nothing can inject between step 1 and 6 by construction.
- **Freshness:** A frame older than 200 ms at the tracker is discarded (and triggers a quality flag). A `PointerTarget` older than 100 ms is not used for a click.
- **No lock held across I/O** (device open/close, injection, file writes happen outside shared-state locks).

## 6. Activation FSM (Controller)

Detailed semantics and timings are in [05 — Activation & Hotkeys](05-activation-and-hotkeys.md). Here is the state contract.

| State | Camera | Inference | Pointer | Allowed transitions |
| --- | --- | --- | --- | --- |
| `Disarmed` | Closed | Off | Untouched | → `Arming` on arm command |
| `Arming` | Opening / first frames | Model warm-up, face lock | Untouched; clicks forbidden | → `Tracking` (face locked + calibration valid + chord released + grace elapsed); → `Calibrating` if no valid calibration; → `Disarming` on cancel/timeout (1.5 s)</br> → `Fault` on camera error |
| `Calibrating` | Open | Active | Untouched; clicks forbidden | → `Tracking` on successful calibration; → `Disarming` on abort/cancel |
| `Tracking` | Open | Active | Moves; clicks allowed under guards | → `Paused` on face lost; → `Disarming` on disarm event; → `Fault` on device error |
| `Paused` | Open | Active (searching) | Frozen; no clicks | → `Tracking` on face reacquired; → `Disarming` on `face_lost_disarm_ms` (10 s) or disarm event |
| `Disarming` | Closing | Stopped | Frozen; no clicks | → `Disarmed` when closed (bounded by 1 s) |
| `Fault` | Closing | Off | Untouched | → `Disarmed` after notifying user |

**Arm prerequisites checked in `Arming`:** chord fully released (physical modifier mask empty for chord keys), camera opened, model ready, calibration profile present & fingerprint-valid (display layout, scale, camera), permissions still granted. If calibration is missing or stale → `Calibrating`.

**Grace:** after entering `Tracking`, a `arm_grace_ms = 400 ms` window exists in which cursor movement is allowed to settle but **clicks are forbidden**; additionally a click requires ≥ 250 ms of continuous valid tracking.

**Disarm triggers (any state → `Disarming`):** toggle chord pressed again; dedicated cancel key (`Esc`, consumed while armed); tray "Stop"; face-lost timeout; session lock / suspend / screen off; camera unplugged; display layout or scale change; active calibration deleted/changed; permission revoked; internal fault; explicit `heimdall disarm`.

## 7. Interaction FSM (Tracker + IntentEngine)

Runs only in `Tracking` and `Paused`. Full rules in [04](04-blink-and-intent.md) and [06](06-interaction-and-cursor.md).

| State | Meaning | Key transitions |
| --- | --- | --- |
| `Searching` | No valid face/gaze | → `Acquiring` on first valid samples |
| `Acquiring` | Gaze valid; cursor settling (`gaze_valid_required_ms = 250`) | → `Hovering` when stable |
| `Hovering` | Pointer follows gaze; fixation detection active | → `Dwell` when stable within radius; → `BlinkPending` when closure starts; → `Searching` on face loss |
| `Dwell` | Dwell timer running, progress ring shown | → `Click` if held for `dwell_ms`; → `Hovering` on gaze leave/cancel; pauses through involuntary blinks |
| `BlinkPending` | Eyes closing/closed; pointer frozen | → `Click` if both-eye closure ≥ intent threshold and spatial guard passes; → `Cooldown`/`Hovering` on reopen if not intentional; → `Paused` if closure > 1200 ms (resting eyes) |
| `Cooldown` | After click (`click_cooldown_ms = 400`): no click, pointer stabilises | → `Hovering` when timer ends (dwell re-arm needs movement/re-fixation) |
| `Paused` | Face lost; HUD hint; auto-disarm timer | → `Acquiring` when face returns; → disarm (controller) on timeout |

## 8. Configuration and storage

### 8.1 Config file (TOML, platform config dir)

```toml
[hotkey]
chord = "Fn+Space"          # default chord; "" = platform default (Fn+Space)
mode = "toggle"             # toggle | hold
cancel_key = "Esc"
allow_external_toggle = true

[activation]
arm_grace_ms = 400
gaze_valid_required_ms = 250
face_lost_disarm_ms = 10000
auto_disarm_idle_ms = 0     # 0 = off

[cursor]
smoothing = "one_euro"      # one_euro | kalman | none
one_euro_min_cutoff_hz = 1.0
one_euro_beta = 0.01
one_euro_d_cutoff_hz = 1.0
deadband_deg = 0.4
mouse_preempt_px = 15
mouse_preempt_cooldown_ms = 1500

[intent]
dwell_ms = 700
dwell_radius_deg = 1.5
intent_blink_min_ms = 450     # refined per-user by blink setup
intent_blink_max_ms = 1200
involuntary_blink_max_ms = 400
post_blink_reacquire_ms = 120
click_cooldown_ms = 400
rearm_move_deg = 2.0
right_click = "off"          # off | wink

[vision]
model = "auto"               # manifest entry id; "auto" picks by hardware
fps = 30                     # adaptive 15..60
face_detect_interval = 1
min_face_ratio = 0.12        # min face box size relative to frame

[overlay]
enabled = true
reticle_style = "ring"
show_dwell_ring = true
show_quality_hint = true

[privacy]
debug_recording = false
store_gaze_samples = false
telemetry = false
```

Config precedence: CLI flags > user config file > built-in defaults. Invalid config never silently falls back: the app starts disarmed and shows the validation error in the settings UI.

### 8.2 Storage layout (per user, platform data dir)

```
<data-dir>/
  config.toml
  profiles/
    default/
      calibration.json.enc      # encrypted calibration profiles (OS keystore key)
      intent.json.enc           # per-user blink thresholds
  logs/
    heimdall.log                  # rotation 5 × 2 MB; no biometric raw data
  models/
    manifest.json               # model ids, versions, sha256, file paths
    *.onnx
```

Calibration details and schema are in [03 — Calibration § Persistence](03-calibration.md#9-persistence). Nothing is written outside `<data-dir>` (plus standard OS window state), and "Delete all data" removes the whole directory and keystore entry.

## 9. Error handling and degradation matrix

| Condition | Detection | Behavior |
| --- | --- | --- |
| Camera busy / missing | Open fails or device vanishes | `Arming` → `Fault`: toast "Camera unavailable — check another app isn't using it"; → `Disarmed` |
| Camera unplugged while tracking | Capture error | Immediate → `Disarming` |
| Permission denied (camera / accessibility / input monitoring) | Platform preflight + open failure | HUD/wizard explaining which permission and how to grant; never arm |
| Model files missing/corrupt | Manifest hash check at startup | App runs; arm blocked with error; offer repair/redownload (signed) |
| No face for 1.5 s | Vision | `Tracking` → `Paused`; HUD "Looking for your face", freeze pointer; auto-disarm at 10 s |
| Face partially out of frame / moving quickly | Vision quality | Keep last valid pointer position; do not click; show quality hint |
| Low light / overexposed | Vision quality score | Drop gaze sample; show hint; no clicks; suggest lighting |
| Multiple faces | Face filter | Use largest face whose box centre is nearest frame centre; require stable selection for 500 ms before clicks; if ambiguous, pause clicks |
| Glasses glare / occlusion | Landmark confidence / blink sanity | Drop samples; after 2 s of unusable frames → `Paused` |
| Calibration stale/invalid (display changed, camera changed) | Fingerprint mismatch at arming | Enter `Calibrating` automatically |
| Calibration validation fails | Calibration fit metrics | Warn, allow retry; do not track until accepted or the user overrides. Override marks the profile degraded and limits gestures to dwell-only. |
| Hotkey registration unavailable | HotkeyService setup | Fall back to second default chord; always offer tray + `heimdall toggle`; show configuration error |
| Injector fails (permission revoked / OS refused) | API error | Immediate `Disarming` + error toast |
| UI/webview crash or hang | Health check | Hot path unaffected; overlay may disappear; disarm remains possible via hotkey/tray/CLI |
| App crash while armed | — | Clicks are atomic down+up so no stuck buttons; OS releases camera when process exits; next launch starts `Disarmed` |
| Sleep/lock/session switch | OS notifications | Auto `Disarming` before/at the event (controls are also invalid across lock) |
| Overlay blocks input (regression) | Self-test at startup (hit-test sample) | Disable overlay and warn; never allow a click-blocking overlay to stay |

## 10. Failure containment rules

1. **Injector is the last gate.** It consults an `InjectionPermit { epoch_current, state == Tracking, chord_modifiers_up, not_in_fault, armed_grace_elapsed }`. If any predicate is false, the click is dropped and logged.
2. **Buttons are never held across events in v1.** Every click is a down+up tap issued together.
3. **Disarm wins races.** If an intent event and a disarm event are ready in the same tick, the disarm is processed first and the intent is discarded by epoch check.
4. **No retries on injection.** A failed injection results in disarm, not a second attempt.
5. **Every drop is observable.** Dropped frames, rejected samples, suppressed clicks (with reason) increment counters shown in diagnostics.

## 11. Repository layout (planned)

```
heimdall/
  README.md
  docs/                              # this documentation set
  docs/architecture/adr/             # decision records
  crates/
    heimdall-core/                     # domain, FSMs, tracker, calibration math, intent
    heimdall-config/                   # config + encrypted profiles
    heimdall-vision/                   # capture, ONNX runtime, model manifests
    heimdall-platform/                 # hotkeys, injector, overlay glue, displays, permissions
    heimdall-app/                      # wiring, controller, tray, CLI/IPC
    heimdall-research/                 # recording, replay, bake-off, benchmark binaries (not shipped)
  src/                               # Tauri frontend (settings, calibration, overlay)
  src-tauri/                         # Tauri shell config/bindings
  models/                            # manifest + verify tool (artifacts not committed)
  fixtures/                          # small synthetic replay data; larger corpus referenced externally
```

## 12. Extensibility seams

- **Gaze backend:** `GazeEstimator` trait — swap model, or later add an eye-tracker SDK backend (e.g., Tobii) that returns gaze vectors directly and skips vision stages 2–4.
- **Intent gestures:** `IntentEngine` consumes gesture events from pluggable recognisers (dwell is positional; blink/wink/hold are body-triggered).
- **Pointer backends:** `PointerBackend` per OS.
- **Hotkey backends:** `ChordListener` per platform; external-trigger CLI is always available.
- **Calibration models:** `ScreenMapping` trait (ridge → MLP) with the same fit/predict interface.
- **Config keys are additive:** unknown keys warn (never crash), removed keys migrate via a versioned schema.

## 13. Observability

- Structured logs (tracing): session transitions, chord events, drops/suppressions with reasons, injection outcomes, model/timing summaries. **Never** timestamps of raw gaze with coordinates? (Calibration debugging logs are opt-in local only; default logs contain counts and durations, not gaze positions.)
- In-app diagnostics panel: current state, epoch, fps, per-stage latency percentiles, sample drop reasons, calibration metrics, permission status, active models/hardware EP.
- Local metrics counters only; opt-in export of aggregate diagnostics (no frames, no gaze traces, no calibration blobs).

## 14. Related decisions

[ADR-0001 Tauri/Rust](architecture/adr/0001-cross-platform-tauri-rust-shell.md) · [ADR-0003 activation gating](architecture/adr/0003-activation-gated-gaze-sessions.md) · [ADR-0005 real cursor](architecture/adr/0005-real-cursor-with-overlay-reticle.md)
