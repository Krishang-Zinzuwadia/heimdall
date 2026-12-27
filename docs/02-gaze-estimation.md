# 02 — Gaze Estimation

## 1. Purpose and outputs

The vision pipeline turns a camera frame into a compact, per-frame **feature vector** that the calibration layer maps to screen coordinates. It also produces the **eye-closure signal** used by the blink/intent subsystem ([04](04-blink-and-intent.md)).

Per processed frame it outputs:

1. `FaceObservation` — face box, landmarks (eye contours, irises, nose, face outline), blendshape scores (if available), head pose, quality flags.
2. `GazeVector` — appearance-based gaze direction (yaw, pitch) in camera frame plus confidence/composition.
3. `BlinkSample` — per-eye openness scores and the eye-closure state timeline ([04](04-blink-and-intent.md)).
4. `GazeSample` — the fused, calibration-ready feature vector + epoch/timestamps.

The pipeline does **not** know about screen coordinates, calibration, cursor, or clicks.

## 2. Signal chain

```
Frame (RGB)
  │
  ├─► Face detection ──► FaceBox (largest/central face)
  │
  ├─► Face landmarks + blendshapes ──► 478 landmarks, eye contours, iris, 52 blendshape scores
  │        │
  │        ├─► Head pose (solvePnP / regression) ──► yaw, pitch, roll + translation proxy
  │        ├─► Iris offsets (normalized to eye contour) ──► gaze features
  │        └─► Eye Aspect Ratio + blendshape blink scores ──► BlinkSample
  │
  ├─► Gaze model (face/eye crop) ──► gaze yaw/pitch (+ bin distribution) ──► GazeVector
  │
  └─► Frame quality (brightness, blur, clipping, face size) ──► quality flags
          │
          ▼
   GazeSample (feature vector + timestamps)
```

## 3. Stage definitions

### 3.1 Capture requirements

- Resolution: 640×480 minimum; prefer 640×480@30 or 720p@30 if latency stays in budget. Downscale before inference as needed.
- Frame rate: 30 fps nominal, adaptive 15–60 ([08](08-latency-and-performance.md)).
- Colour: convert to RGB; normalise per model card.
- Timestamp: monotonic clock at capture completion; carry `frame_index`.
- Distance envelope: face width in frame ≥ `min_face_ratio` (default 0.12 of frame width) and ≤ 0.75; actual usable range ≈ 40–90 cm depending on FOV.
- Camera controls: disable driver frame buffering (lowest-latency mode); keep auto-exposure on, but flag large exposure jumps between frames (they correlate with tracking error); set anti-flicker (50/60 Hz) from locale to avoid landmark jitter from LED/fluorescent flicker.

### 3.2 Face detection

- Output: axis-aligned face box + coarse keypoints (eyes, nose, mouth) for landmark ROI.
- **Candidates (all ONNX via `ort`):**
  - **YuNet** (OpenCV Zoo) — tiny, fast, permissive license, good at 320×320.
  - **SCRFD**-class — accurate, slightly heavier.
  - **BlazeFace-class** — very fast; ONNX port available.
- Default plan: YuNet-class ONNX through a shared Rust `FaceDetector` implementation used identically by the research binaries and the app. Swappable behind the trait.
- **Tracking optimisation:** run full detection every frame in the benchmark/bake-off; in production, run detection every frame at 30 fps if budget allows, otherwise every 2nd–3rd frame with ROI expansion from previous box (vision budget in [08](08-latency-and-performance.md)).
- **Face selection:** choose the face with the largest area; if a second face is > 50% of the largest, flag `multiple_faces` (quality penalty) and require the selected face to remain stable for 500 ms before clicks are allowed.
- **Loss handling:** if no face for > 1.5 s → Controller `Paused` ([01 § 6](01-architecture.md#6-activation-fsm-controller)).

### 3.3 Landmarks, iris, blendshapes

The pipeline needs: eye contour points (for EAR and iris normalisation), iris centres (for gaze features), head pose reference points (nose, chin, eye corners), and eye-closure scores (blendshapes preferred).

Everything runs in Rust via `ort`:

- **ONNX landmark model** (PIPNet-class / 2D-106-landmark model, or equivalent eye-landmark model) giving eye contours + face outline + iris (iris may come from a separate small ONNX model or contour geometry).
- **ONNX face+landmark graph** (single model returning box + 98/106 landmarks; blendshape scores separate) as an alternative candidate.
- **Eye-closure scores:** an ONNX blendshape model providing ARKit-style `eyeBlinkLeft`/`eyeBlinkRight` channels where a permissively licensed, portably runnable model is available; otherwise closure is derived from EAR (personal thresholds, [04](04-blink-and-intent.md)). The bake-off compares blendshape vs EAR separation.
- **MediaPipe Face Landmarker** has no official Rust binding and is therefore **not** part of the pipeline or tooling; it may only appear in published-evaluation references, never at runtime.

**Decision status:** the `LandmarkDetector` trait hides the choice. The default candidate is an ONNX landmark model in the Rust hot path; the M0 bake-off compares candidate ONNX landmark models on the replay corpus (error contribution, latency, blendshape availability).

**Head pose:** estimate from 6+ stable landmarks (eye corners, nose, mouth corners, face outline) via `solvePnP` against a generic 3D face model, or a small regression head. Output yaw/pitch/roll and face translation in camera units. Used for:

- feature vector (head pose explains a large part of the mapping),
- gating (extreme pose e.g. |yaw| > 35° or |pitch| > 30° → lower confidence, suppress clicks),
- HUD hint ("look toward the screen").

### 3.4 Gaze model

**Output definition:** per-eye or per-face gaze direction as `(yaw_deg, pitch_deg)` in the camera/head-normalised frame, following the chosen model's convention. The pipeline standardises this to the feature vector of § 4.

**Candidate survey** (to be validated in M0; verify licenses before shipping — several research releases are non-commercial):

| Model family | Input | Notes | Role |
| --- | --- | --- | --- |
| **L2CS-Net** (ResNet-18 / ResNet-50 backbone; bins + regression head) | Face crop (model-specific size, typically 224/448 px) | Strong general-purpose face-based gaze; simple ONNX export; ResNet-18 fits CPU/GPU budgets | **Default candidate** |
| **ETH-XGaze** (full-face appearance-based ResNet) | Face crop 224/448 | High accuracy, trained on large multi-condition set; heavier; check license | Alternative / reference |
| **Gaze360**-trained ResNets | Face crop | Wide-FOV orientation data; good generalisation; similar architecture | Alternative |
| **MobileGaze / lightweight MobileNet-class** | Face crop 224 | Faster, somewhat less accurate; good for CPU-only fallback / adaptive degradation | Fallback model |
| **MediaPipe iris + head-pose heuristic** | Landmarks only | No learned gaze; rough; useful as sanity baseline and blink-only fallback | Baseline only |
| **WebGazer-style regression on landmarks** | Landmarks | Needs per-user calibration to even be meaningful; weak with head motion | Not used |
| **Vendor eye trackers (Tobii etc.)** | Hardware SDK | Not v1; backend seam only | Future |

**Why "gaze vector" alone is not enough:** the appearance model estimates eye direction relative to the face/head; the same gaze vector on screen differs with head position and distance. The calibration regressor (section 4, [03](03-calibration.md)) therefore receives gaze **plus** head pose, face box/position, iris offsets, and interocular distance. Do not rely on ray–plane intersection from gaze alone; it ignores offsets and camera extrinsics we do not know reliably.

**Confidence:** derive from (a) model's own uncertainty if available (bin entropy / regression variance), (b) landmark visibility and iris detection confidence, (c) frame quality, (d) head pose proximity to calibration range. Use it to drop samples and suppress clicks; never use it to "average" conflicting gaze guesses.

### 3.5 Preprocessing conventions

- Crop selection: face box expanded by 20–30% as specified per model card; preserve aspect ratio; letterbox, do not distort.
- Normalisation: per model card (mean/std, RGB order, scale). Encapsulate preprocessing inside each `GazeEstimator` implementation; a manifest documents input shape, normalisation, and class labels.
- Quantisation: FP16/INT8 in M4 where accuracy loss is ≤ 0.2° median; measure.
- Warm-up: one dummy inference per loaded model at app start (no camera needed) to avoid first-frame latency; models stay loaded in RAM while app runs (they are not biometric data).
- Determinism: default to single-threaded inference per model where latency allows; pin ORT threads to avoid contention with capture.

### 3.6 Frame quality and validity gates

A `GazeSample` is **invalid** (dropped from calibration/tracker, counter incremented) if any of:

| Gate | Default | Rationale |
| --- | --- | --- |
| `face missing` | — | obviously |
| `face too small` | box width < 0.12 × frame width | too few pixels for landmarks |
| `face clipped` | > 20% of face box outside frame | pose estimation unreliable |
| `extreme pose` | \|yaw\| > 35° or \|pitch\| > 30° or \|roll\| > 25° | outside calibrated range; marks quality `low` |
| `low light` | mean luma < 40 (0–255) | landmarks degrade |
| `overexposed` | clipped pixels > 15% in face box | glare |
| `motion blur` | variance of Laplacian in face ROI < threshold | saccade/head movement blur |
| `eyes closed` | closure state closed/opening | gaze undefined (freeze handled downstream) |
| `multiple faces ambiguous` | two faces within 50% area | wrong-face risk |
| `stale frame` | age at tracker > 200 ms | clock/lag issue |

Quality flags are carried with the sample; the tracker and HUD use them for hints (`low_light`, `move_closer`, `face_not_found`, `look_forward`).

### 3.7 Blink signal (summary)

Two independent signals, combined in [04](04-blink-and-intent.md):

- **Blendshape-based:** `eyeBlinkLeft` / `eyeBlinkRight` in 0–1 (ARKit-style channel names; from a blendshape ONNX model when available, otherwise rely on EAR).
- **Geometric EAR:** from 6 eye-contour points per eye:

```
EAR = (||p_top1 − p_bottom1|| + ||p_top2 − p_bottom2||) / (2 · ||p_left − p_right||)
```

Range ≈ 0.15 (closed) to 0.30+ (open); varies by person → thresholds must be per-user relative to a personal open-eye baseline (see 04).

### 3.8 Eye-closure coupling to gaze

When a blink begins, the last valid gaze sample **before closure** is frozen and forwarded as the "held" pointer position; samples during closure are marked invalid for gaze but valid as blink observations. After reopening, the tracker waits `post_blink_reacquire_ms = 120` before accepting gaze again (many saccades occur during blinks — [06](06-interaction-and-cursor.md)).

## 4. Feature vector specification

This is the contract between vision and calibration. Order and definitions are stable; adding features versions the vector (`feature_version`).

| # | Feature | Definition / normalisation | Why |
| --- | --- | --- | --- |
| 0 | `bias` | constant 1.0 | regressor intercept |
| 1–2 | `gaze_yaw`, `gaze_pitch` | model output in degrees, camera frame | primary gaze signal |
| 3–4 | `gaze_x`, `gaze_y` | expectation of the model's bin distribution (sin/cos or unit vector x/y) | richer than argmax; captures model spread |
| 5–6 | `gaze_conf`, `gaze_entropy` | 0–1; bin entropy normalised | sample weighting; validity |
| 7–8 | `face_cx`, `face_cy` | face box centre normalised to frame [0,1] | head translation proxy |
| 9 | `face_w` | face box width normalised to frame width | distance proxy |
| 10–12 | `head_yaw`, `head_pitch`, `head_roll` | degrees | head contribution to gaze; gating |
| 13–14 | `iris_lx`, `iris_ly` | left iris centre relative to left eye contour bounding box, normalised to [−1,1] | fine eye pose |
| 15–16 | `iris_rx`, `iris_ry` | right iris, same | fine eye pose |
| 17 | `iod` | interocular distance / face box width | face geometry normalisation |
| 18 | `face_aspect` | face box width / height | camera tilt/head pitch proxy |

The vector is **19 dimensions, indices 0–18**. Eye-closure features are deliberately excluded — gaze mapping is invalid during closure and closure is handled as a separate blink signal. Interaction terms (e.g., `gaze_yaw × face_cx`, `gaze_yaw × face_w`) are supplied by the **polynomial feature expansion inside the calibration model** ([03 § 4](03-calibration.md#4-mapping-model)), not stored here. If calibration later requires additional raw features (e.g., camera intrinsics), bump `feature_version`.

**Normalisation for regression:** all features are standardised (z-score) using statistics stored with the calibration profile, so the same scaled feature vector is used at fit and predict time.

## 5. Failure modes and mitigations

| Failure | Symptom | Mitigation |
| --- | --- | --- |
| Glasses reflections / tinted lenses | Iris landmarks jump; gaze spikes | Confidence drop, spatial spike rejection in tracker, quality hint; user removes glare source |
| Low light | Landmarks noisy, EAR thresholds shift | Guidance to add light; relax nothing silently; disable clicks when quality unusable |
| Face half off-screen / side | Pose extreme, error grows | `extreme pose` gate; HUD "look forward"; pause clicks |
| Head moving | Error spikes | Head-motion check via face box velocity; suppress clicks during fast head motion (> ~10°/frame); tracker smoothing |
| Person leaning in/out | Scale mismatch vs calibration | Sample weighting; calibration envelope; re-validating via quick check if drift; feature `face_w` lets regressor compensate within range |
| Rolling shutter / fast saccade | Blurred face crop | Drop blurred frames; don't sample during saccades |
| Multiple people | Face swap | Largest/central selection + stability 500 ms; pause clicks on ambiguity |
| Camera auto-exposure "pumping" | Slow brightness oscillation / landmark jitter | Anti-flicker setting; quality flag; consider AE lock option (post-M2 experiment) |
| Sunlight / IR-ish backlight | Silhouette | Low-light/high-contrast quality flags |
| Dog/cat/photo of a face | Detector false positive | Landmark confidence + blink liveness-ish signal; no special anti-spoof in v1 (attack requires physical keyboard chord — see [10 § 4](10-privacy-and-security.md#4-threat-model)) |
| Face detector bias across skin tones/ages/makeup/beards | Missed/lower confidence detections | Test matrix includes diverse participants ([09](09-evaluation-and-testing.md)); choose detector/model with the best worst-case recall in M0; never silently drop; hints for framing |

## 6. Accuracy expectations

- Raw pretrained appearance models on unseen webcam users: roughly **4–8°** mean angular error depending on dataset/model, worse with head pose and low light (published cross-dataset MAEs vary).
- After per-user 9-point calibration in normal conditions: target **median ≤ 2.0°, p90 ≤ 3.0°** on a 24″ 1080p display at 50–70 cm ([09](09-evaluation-and-testing.md)).
- System should communicate accuracy through behaviour:
  - fine for targets ≥ 48 px,
  - marginal for 24–32 px toolbars (use dwell + precision tactic: settle slowly; or future precision mode),
  - unusable for 10 px icons without zoom.

## 7. Production vs research pipeline (same Rust code)

| Concern | Research / replay binaries (`heimdall-research`) | Production app |
| --- | --- | --- |
| Frame source | Recorded video / frame sequences | `nokhwa` (MSMF / AVFoundation / V4L2) |
| Face/landmarks/gaze/blink | Same `heimdall-vision` + `ort` models | Same code and model artifacts |
| Purpose | Model bake-off, metrics, dataset experiments | Shipped hot path |
| Shared | Model manifest, feature vector, fixtures, gold metrics ([09](09-evaluation-and-testing.md)) | Same |

Because both use the same Rust pipeline code, the replay runner produces the **same `GazeSample` stream** from a recorded video as production does (given the same decoded frames and model) — there is no second implementation to drift. Replay benchmarks therefore transfer directly.

## 8. Research appendix — training our own model (M5, conditional)

**Gates before starting (all must hold):**

1. Off-the-shelf + calibration misses the accuracy target on the internal benchmark by a margin that matters to users (> 25% error reduction needed at 96 px hit-rate level), or
2. A specific robustness dimension (e.g., low light, glasses) blocks adoption and data shows the off-the-shelf model is the bottleneck after interaction work is done,
3. We have consenting labelled data at sufficient scale.

**What it would take:**

- **Datasets (evaluation/pretraining candidates; check licences):** GazeCapture (large, mobile/webcam-like, ~1450 participants), MPIIFaceGaze (15 participants, 213k frames), ETH-XGaze (110 participants, extreme head poses), Gaze360 (front-facing subset usable for appearance gaze), EVE (real-world webcam gaze; useful evaluation set). These do not directly match "desktop webcam + screen at 60 cm" — model selection on them is only a proxy.
- **Most plausible path:** not from-scratch, but **personalisation**: fine-tune a pretrained backbone on the user's own calibration session (few hundred frames) to produce a small user-specific adaptation head (last layer / adapter) stored with the calibration profile. Target: ≥ 20% error reduction over the linear/MLP mapping.
- **Data needed for a personal adapter:** 9–16 calibration points × ~1 s of frames each ≈ 300–600 frames, with target labels; works only if the calibration UI captures full frames (opt-in) — privacy implications: keep on-device only, discard raw frames after training unless the user opts into keeping the session for their own recalibration.
- **Model work items:** pinned ONNX artifact + manifest metadata; personalisation of a small adaptation head trained in Rust (`candle`, CPU) on the user's own calibration frames and exported to ONNX; on-device inference cost (≤ 5 ms extra); acceptance comparison against the non-personalised pipeline on held-out targets; fallback when adapter training fails. If training in Rust proves impractical, the research item stays unstarted rather than adding another language.
- **Do not** plan to train a general gaze model from scratch in this project: data scale, licensing, and compute are not justified versus calibration + personal adaptation.

## 9. Open experiments / questions for M0

1. L2CS-Net (R18) vs MobileGaze-class vs ETH-XGaze-class: accuracy (calibrated and uncalibrated) and latency on target hardware (CPU-only laptop, integrated GPU, discrete GPU).
2. Landmark stack: candidate ONNX landmark models vs ONNX face+landmark graphs — error contribution, latency, packaging effort, blendshape availability (and blendshape vs EAR-only separation).
3. Feature vector ablation: is `iris_l/r`, `gaze_x/y`, or `face_*` adding error? Do we need `feature_version` 2 with camera intrinsics?
4. Blendshape blink vs EAR-only: separation of voluntary/involuntary closures ([04](04-blink-and-intent.md)).
5. Face detector cross-demographic recall on the internal test set.
6. ONNX Runtime execution providers: CPU latency of default model at 30 fps; DirectML/CoreML gains and stability.
