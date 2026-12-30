# Third-Party Notices

Heimdall's source code is licensed under the MIT License (see `LICENSE`).

## Crates

Rust dependencies are pinned in `Cargo.lock`; their licenses are available
from their respective crates.io entries (most are MIT / Apache-2.0 dual
licensed). Run `cargo metadata` or a license-audit tool before distributing
binaries to generate a complete notice bundle.

## ONNX Runtime (`ort` / `ort-sys`)

The optional `onnx` feature links ONNX Runtime (MIT License). Prebuilt
binaries downloaded by `ort-sys` are subject to the ONNX Runtime license and
the licenses of bundled execution providers.

## Bundled model artifacts

ONNX model files are committed under `assets/models/` and pinned by SHA-256 in
`assets/models/manifest.json`.

### YuNet face detector

- Artifact: `assets/models/face_detection_yunet_2023mar.onnx`
- Model: YuNet `face_detection_yunet_2023mar` (face detection + 5 keypoints)
- License: MIT, Copyright (c) 2020 Shiqi Yu <shiqi.yu@gmail.com>
- License text: `assets/models/LICENSE-yunet.txt`
- Source: <https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet>

### MobileGaze MobileOne S0 gaze estimator

- Artifact: `assets/models/mobileone_s0_gaze.onnx`
- Model: MobileGaze `mobileone_s0` (L2CS-Net-style 90-bin yaw/pitch gaze head)
- License: MIT, Copyright (c) 2024 Yakhyokhuja Valikhujaev
- License text: `assets/models/LICENSE-mobilegaze.txt`
- Source: <https://github.com/yakhyo/gaze-estimation>
- **Caveat:** the weights were trained on the Gaze360 dataset, which is
  distributed under research-only terms. Audit this before redistributing
  binaries commercially or shipping at scale.

Any additional or user-supplied models must be pinned by SHA-256 and **must** be
audited for license and redistribution terms before being bundled or shipped
(e.g., L2CS-Net, ETH-XGaze, Gaze360, MobileGaze, and landmark/face-detection
model families each have their own license terms; some research releases are
non-commercial). Datasets used for evaluation (GazeCapture, MPIIFaceGaze,
ETH-XGaze, Gaze360, EVE) likewise have research-only terms in many cases.

## Tauri / WebView

The desktop shell uses Tauri 2 (Apache-2.0 / MIT) and the platform system
webview (WebView2 on Windows; WKWebView on macOS; WebKitGTK on Linux).
