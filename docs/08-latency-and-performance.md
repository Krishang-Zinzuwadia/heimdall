# 08 — Latency & Performance

## 1. Why this matters

Gaze control fails when latency is visible: the pointer feels "draggy", dwell overshoots, blink clicks feel delayed. Performance also decides which laptops can run Heimdall CPU-only. This doc sets per-stage budgets, the measurement method, and the adaptive degradation ladder.

## 2. End-to-end latency budgets

All numbers are targets; p95 unless noted. Measured from the moment the physical gaze change (or eye closure) is captured to the moment the OS state update is issued.

| Path | Budget | Notes |
| --- | --- | --- |
| **Gaze change → pointer at new position** (fixation-to-fixation) | **≤ 150 ms p95** | Includes capture frame + vision + tracker settling; see stage table |
| **Gaze change → pointer visibly moving** (saccade end acknowledged) | ≤ 100 ms p95 | Saccade hold policy adds at most one fixation detection window (~120 ms) on top of raw pipeline; target number is measured from fixation start to pointer arrival |
| **Blink closure complete → click injected** | ≤ 2 frames (67 ms at 30 fps) + injection ≤ 5 ms after gesture end | Gesture end for long-blink click is at reopen; detection latency ≤ 67 ms |
| **Dwell completion → click injected** | ≤ 2 frames (67 ms) | Timer runs on sample stream |
| **Arm chord release → pointer controllable** | **≤ 600 ms p95** | Camera open (~150–300 ms) + face lock + grace |
| **Disarm event → injection impossible** | ≤ 100 ms (p99 ≤ 1 sample tick) | Epoch/state guard synchronous |
| **Disarm → camera released** | ≤ 1 s p95 | Device close may block; target < 250 ms typical |
| **Arm → first frame** | ≤ 350 ms p95 | Cold camera open is the main cost |
| **Calibration point capture** | 1.2 s per point ± 1 frame | UI timer; sample timestamps define 300 ms settle + 900 ms window |

### 2.1 Per-frame stage budgets (30 fps, frame budget 33.3 ms)

Design budget assumes CPU-only execution on a mid laptop as the minimum viable profile; GPU execution (DirectML/CoreML) is the fast path.

| Stage | CPU-only target | GPU target | Notes |
| --- | --- | --- | --- |
| Capture + conversion + handoff | ≤ 4 ms | ≤ 3 ms | Driver latency is outside our control; avoid extra copies; drop-oldest |
| Face detection | ≤ 5 ms | ≤ 2 ms | On mid CPU, run every 1–2 frames with ROI tracking if needed |
| Landmarks + iris + blendshapes | ≤ 8 ms | ≤ 3 ms | Model-dependent; the heaviest vision stage on CPU |
| Head pose | ≤ 0.5 ms | ≤ 0.5 ms | SolvePnP on few points |
| Gaze model | ≤ 8 ms | ≤ 2 ms | Mobile-class net on CPU; L2CS-R18 on GPU ideal |
| Fusion/features/quality | ≤ 0.5 ms | ≤ 0.5 ms | |
| Calibration regressor + smoothing + fixation | ≤ 0.5 ms | ≤ 0.5 ms | |
| Intent FSM | ≤ 0.2 ms | ≤ 0.2 ms | |
| Overlay update (webview) | asynchronous ≤ 16 ms | ≤ 16 ms | Never on the hot path |
| Pointer injection | ≤ 2 ms | ≤ 2 ms | OS call |
| **Total hot path** | **≤ 29 ms** (within 33.3 ms) | **≤ 13 ms** | Headroom ≥ 4 ms at 30 fps CPU-only |

**CPU-only profile target hardware:** 4-core/8-thread laptop x86-64 from ~2021+ (e.g., mid-range Intel/AMD mobile) with integrated graphics. If the chosen guide model cannot meet the 8 ms CPU target, use the MobileGaze-class fallback automatically in `model = "auto"` mode; log which model was chosen and why.

**Frame skipping:** it is safer to process 15 fps than to let latency grow. If the pipeline takes longer than one frame interval, the latest-frame slot automatically drops intermediates; the effective rate degrades 30 → 20 → 15 fps. Never queue.

## 3. Measurement methodology

- **Clock:** one monotonic clock (`Instant`/`QueryPerformanceCounter`/`CLOCK_MONOTONIC`). Capture completion timestamp (`ts_cap`) + pipeline stage timestamps carried with the frame; stage durations recorded in a lock-free ring buffer (last 600 frames).
- **Latency definition:** for offline evaluation, a synthetic target step at timestamp T in the replay stream → pointer target timestamp T' when tracker output first equals the new position (within 0.5°). For UI, the perceived freshness is `now − ts_cap` of the last applied sample.
- **Blink latency:** synthetic closure timestamp → `ClickIntent` timestamp.
- **Arm latency:** hook chord-release timestamp (from event time) → Controller state == `Tracking` and pointer enabled.
- **Percentiles:** p50/p90/p95/p99 computed over rolling 10 s windows; diagnostics panel shows current numbers.
- **Instrumentation is compile-time gated (`tracing` spans) and disabled on the hot path except counters.**

## 4. Resource budgets

| Resource | Budget (30 fps, CPU-only profile) | Notes |
| --- | --- | --- |
| CPU | ≤ 40% of one core average (allow short spikes to 100% on a core) | Multi-threaded inference pinned to dedicated threads |
| Memory (RSS) | ≤ 500 MB | Models + webview + buffers |
| GPU (fast path) | ≤ 30% iGPU / negligible dGPU | Optional; DirectML / CoreML execution providers |
| Disk | ≤ 150 MB installed + ≤ 100 MB models (quantised where possible) | |
| Battery mode | ≤ 15% of one core while `Tracking`; **0 while `Disarmed`** | Idle: no timers more frequent than 1 Hz besides tray/hotkey thread |
| Network | none | No telemetry; updater only on explicit check/schedule |

**Disarmed profile:** hotkey hook thread wakes only on key events; no polling loops; no timers except optional update checks. Prove with an idle power measurement (no camera handle, no CPU above 0.1%).

## 5. Adaptive degradation ladder

Triggered by measured per-frame total time over a rolling 1 s window:

| Level | Trigger | Action |
| --- | --- | --- |
| 0 (full) | frame total ≤ 24 ms (30 fps capable) | default; 30 fps; full model |
| 1 | > 24 ms for 1 s | face detection every 2nd frame with ROI; cap 30 fps |
| 2 | > 28 ms for 1 s | switch to lightweight gaze model (manifest lightweight entry); 30 fps |
| 3 | > 33 ms for 1 s | drop to 20 fps; face detection every 3rd frame |
| 4 | > 50 ms for 1 s | drop to 15 fps; landmarks-only for blink, hold gaze; HUD "Performance limited" |
| 5 | > 80 ms for 2 s | pause tracking (`Paused`-like performance hold) with HUD; offer reduce resolution; disarm if persists > 10 s |

Rising back up is hysteretic: improve only after 5 s at a lower load. Log every level change (for diagnostics) and show a subtle chip when below level 0.

## 6. Camera and capture tuning

- Request: 640×480 @ 30 fps for CPU profile; 1280×720 @ 30 fps for GPU if model input benefits; never request > 30 fps by default (60 fps is an opt-in fast mode for 60 Hz displays in M4 experiments).
- Use lowest-latency capture mode: Windows Media Foundation (or DirectShow fallback) with frame queue disabled; macOS AVFoundation with `alwaysDiscardsLateVideoFrames`; V4L2 with `V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC` and small buffer count (2–3).
- Avoid re-negotiating format on arm: open → negotiate → first frame; cache the negotiated params so re-arm is fast.
- Auto-exposure: leave on during arming; consider locking AE/AWB for the session if supported and if luminance is stable (prevents flicker/landmark jitter); implement as experiment in M1 and measure.
- Anti-flicker: set power-line frequency to match locale (Windows `IAMVideoProcAmp`/`CameraControl` if exposed; V4L2 `power_line_frequency`; macOS may not expose).
- Camera open budget includes driver startup; if a camera consistently takes > 800 ms to open, show "camera slow to start" in diagnostics and keep the arming spinner.

## 7. Model and inference optimisation

- **Model choices:** run the bake-off ([02 § 9](02-gaze-estimation.md#9-open-experiments--questions-for-m0)); pick a default that fits CPU budget and a lightweight fallback.
- **ONNX Runtime:** DirectML (Windows), CoreML (macOS), CPU fallback; `ort` crate with execution provider selection by config; pre-allocate arenas; run single-threaded per model to avoid thread oversubscription with capture/UI; pin thread affinity on Windows if needed.
- **Quantisation:** try FP16 / dynamic INT8 for detection/landmark models and the gaze backbone in M4; accept if calibrated median error increase ≤ 0.2° and no new instability (quantised model must pass replay goldens).
- **Input sizes:** keep model input to the size specified in the manifest; downscale frames once to the model's required input (avoid repeated resizes per stage; share the downscaled ROI where possible).
- **Warm-up:** one dummy inference at app start for each loaded model; also warm the allocator (2 runs) so first real frame meets budget.
- **Avoid the webview in the hot path** (already mandated); overlay updates coalesced and capped at 30 Hz; overlay CSS animations use transforms only.
- **Memory:** reuse frame buffers (pool of 3), avoid per-frame allocations in the tracker (preallocated vectors).

## 8. Profiling and counters

- Counters (exported to diagnostics panel and local logs): `fps_effective`, `stage_ms` percentiles per stage, `frames_dropped_by_reason` (stale, no_face, blurry, low_light, multiple_faces), `samples_rejected_by_reason`, `calibration.predict_ms`, `inject_ms`, `arm_ms`, `degrade_level`, `model_id`.
- Profiling tools: `tracing`/`puffin` spans on the Rust side; replay harness can run headless with `--profile` and print stage distribution.
- A repeatable benchmark script (`research/bench.py` or Rust bin `heimdall-bench`) runs the standard replay corpus at fixed settings, outputs JSON (per-stage ms, accuracy, fps), committed as a baseline for regressions in M2+.

## 9. Testing and acceptance criteria

| Test | Criterion |
| --- | --- |
| Synthetic replay at 30 fps (target hardware) | Full pipeline ≤ 29 ms p95 per frame (CPU-only profile); no queued frames; effective fps ≥ 28 |
| End-to-end pointer latency in replay | ≤ 150 ms p95 from simulated fixation onset to pointer target at new location |
| Arm latency (human, 50 trials × 3 devices) | p95 ≤ 600 ms; first frame p95 ≤ 350 ms |
| Disarm to camera release | p95 ≤ 1 s, median ≤ 300 ms |
| Disarm to injection impossible | ≤ 1 tracker tick (≤ 33 ms); verified by state probe |
| Idle (disarmed) | CPU ≤ 0.1% average; no camera handle; wakeups ≤ 1/s |
| Battery/energy note | Document measured mWh/min during tracking on reference laptop; set expectations in docs |
| Degradation ladder | Synthetic slow model injection (artificial sleeps) walks levels 0→5 and recovers with hysteresis; HUD reflects level |
| Memory | RSS ≤ 500 MB after 10-minute armed session; no growth > 5% over 30 min (leak check) |
| Quantised models | Replay accuracy within 0.2° median of FP baseline; latency improves or equal |
| Webview hang | Simulated UI stall does not change pipeline timings or injection safety |
| Startup | App cold start to ready (models loaded) ≤ 2.5 s; models preload without camera |
