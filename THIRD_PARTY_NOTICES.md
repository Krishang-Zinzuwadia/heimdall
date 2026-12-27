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

## Model artifacts (not bundled)

No ONNX model files are committed to this repository. Model artifacts are
pinned by SHA-256 in `models/manifest.json` when supplied, and **must** be
audited for license and redistribution terms before being bundled or shipped
(e.g., L2CS-Net, ETH-XGaze, Gaze360, MobileGaze, and landmark/face-detection
model families each have their own license terms; some research releases are
non-commercial). Datasets used for evaluation (GazeCapture, MPIIFaceGaze,
ETH-XGaze, Gaze360, EVE) likewise have research-only terms in many cases.

## Tauri / WebView

The desktop shell uses Tauri 2 (Apache-2.0 / MIT) and the platform system
webview (WebView2 on Windows; WKWebView on macOS; WebKitGTK on Linux).
