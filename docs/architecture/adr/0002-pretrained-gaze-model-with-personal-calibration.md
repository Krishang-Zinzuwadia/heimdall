# ADR-0002: Use pretrained gaze models with per-user calibration; no from-scratch model training in v1

## Status
Proposed

## Context
The project wants a webcam-based eye-tracking model. Two paths were considered: (a) train/own a gaze model, or (b) build software around existing models. Forces:
- Accuracy requirement for the productivity use case is roughly 2–3° after calibration (targets ≥ 48–96 px on a 1080p display at 60 cm). Pretrained appearance-based models reach usable raw accuracy, and a per-user calibration mapping removes much of the remaining systematic error.
- Training a general gaze model from scratch requires large labelled datasets (GazeCapture, MPIIFaceGaze, ETH-XGaze, Gaze360, EVE-class), significant compute, and does not automatically generalise to arbitrary webcams, lighting, and people. Dataset/model licences are often research-only.
- The actual product risk lies in interaction quality: activation gating, calibration UX, blink-vs-intent disambiguation, latency, OS integration, and safety — none of which a custom network solves.
- Time budget and team size favour validating the product end-to-end first.

## Decision
- Use a **pretrained appearance-based gaze estimator** (default candidate: an L2CS-Net-class ONNX model; lightweight MobileGaze/MobileNet-class fallback for CPU-only profiles) combined with face landmarks/iris features (ONNX landmark models and ONNX blendshape/EAR closure signals, all via `ort` in the Rust pipeline; exact models decided in M0). All artifacts are pinned by manifest/hash; if an upstream model ships only research checkpoints, conversion to ONNX is a one-off external artifact step outside this repository — the codebase stays Rust-only.
- Add a **per-user, per-display calibration layer** (ridge regression on polynomial features of gaze + head pose + face/iris features; small MLP only if experiments justify it) that maps model features to screen coordinates.
- Do **not** train a general gaze model from scratch in v1.
- Custom ML is limited to optional, small, per-user research items after 1.0 (guided by gates in docs/02-gaze-estimation.md § 8): a learned intentional-blink/intent classifier and a personal refinement adapter fine-tuned on the user's own calibration data on-device, trained in Rust (e.g., `candle`) and exported to ONNX.
- Verify licences and redistribution terms for every model/dataset before shipping; prefer permissively licensed assets and bundle models with a signed, hash-pinned manifest.

## Consequences
**Positive**
- Faster validation of the real product risks; smaller compute/data requirements; runs offline on local hardware.
- Accuracy improvements land where they matter most (per-user calibration) and are straightforward to measure and tune.
- Model layer stays swappable behind a `GazeEstimator` trait; a hardware eye-tracker or a future custom model can replace it without rewriting the app.

**Negative**
- Ceiling on robustness comes from the pretrained models (glasses, low light, extreme head poses, diverse faces); some users may sit near the accuracy limit for small targets.
- Dependency on third-party model quality, licences, and ONNX export feasibility; a model swap invalidates calibration profiles.
- Without a personal model, extreme head motion and unusual setups remain harder to compensate than with an on-device personalised adapter.
- Risk of "just train a model" scope creep — mitigated by explicit gates and M5 staging.

**Revisit if**
- Internal benchmark after calibration misses the accuracy target by a user-relevant margin (gates in docs/02 § 8), or a robustness dimension (e.g., low light, glasses) is blocked by the model after interaction work is complete, and consenting labelled data exists.
