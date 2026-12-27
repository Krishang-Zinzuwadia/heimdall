# ADR-0004: Design for a plain RGB webcam; hardware eye-trackers are a future backend only

## Status
Proposed

## Context
The project direction was chosen as a plain RGB webcam only (built-in laptop or USB webcam, 30 fps, 640×480–720p). Requirements and constraints:
- Zero additional hardware; the product should work on the average laptop.
- Some gaze-tracking techniques rely on infrared illumination and corneal glints (pupil-centre corneal-reflection trackers such as Tobii, or IR-based open-source projects); those give higher accuracy and robustness but require IR cameras/emitters and vendor-specific or hardware-specific pipelines.
- The use case is a productivity shortcut for short bursts, with accuracy targets of ~2° after calibration and comfortable interaction at 48–96 px targets.
- A future accessibility mode, or users with higher precision needs, might benefit from an optical eye-tracker backend.

## Decision
- Design, test, and tune v1 exclusively for **ordinary RGB webcams**. No IR illuminator, no pupil-glint hardware assumptions, no calibration procedures that depend on IR or pupillometry.
- Reach usable accuracy through **per-user calibration + robustness engineering** (quality gates, blink/EAR signals from appearance/landmarks, multi-feature regression, interaction design for larger targets and intentional gestures) rather than hardware upgrades.
- Fix low-light and glasses limitations through guidance (lighting tips, quality hints, calibration validation, movement gating), not extra hardware.
- Keep the `GazeEstimator`/vision interface abstraction so a future hardware backend (vendor eye-tracker SDK) can supply gaze vectors directly, bypassing the RGB vision stages; out of scope for v1 (M5+).
- Capture requirements: any camera exposing 640×480@30 or better via standard OS capture APIs; no special driver.

## Consequences
**Positive**
- Works out of the box on laptops and desktops with no purchase, setup, or drivers; broadest possible audience.
- Simpler privacy/compliance story (only the standard camera permission; normal consumer webcams with hardware LED/shutter).
- No vendor dependency, no IR-safety or hardware-fragmentation concerns.

**Negative**
- Lower accuracy and robustness ceiling than IR trackers: affected by lighting (especially dim/backlit), glasses reflections, makeup, eye shape, camera FOV/placement, and head motion; no pupil size or corneal-glint information.
- Some users/setups will fail calibration validation; the product must communicate limits honestly and avoid over-promising precision.
- Target sizes below ~48 px are marginal on a 1080p display at 60 cm.
- Real-time performance must fit a CPU-only laptop profile (mitigated with lightweight fallback models and ONNX acceleration).

**Revisit if**
- An accessibility-grade mode is pursued and requires IR-level reliability (add hardware backend and dedicated calibration/validation).
- A user-facing precision requirement (e.g., small UI targets, drawing) becomes a product goal that RGB cannot meet after calibration work.
