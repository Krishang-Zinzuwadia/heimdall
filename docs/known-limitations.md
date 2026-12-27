# Heimdall — Known Limitations

This page is deliberately honest about what Heimdall does not do (yet).

## Accuracy and hardware

- **Plain RGB webcam only.** Accuracy depends on lighting, glasses reflections,
  head pose, and camera placement. Target: ~2° median after calibration;
  comfortable clicking is designed for targets ≥ 48 px, with 96 px as the
  benchmark target. Small 16–32 px icons will be unreliable without zoom.
- **No IR / depth / pupil tracking.** No liveness or anti-spoof protection.
- **One face.** Multiple detected faces pause clicks; there is no user
  recognition or multi-user simultaneous tracking.
- **No custom gaze model training.** Pretrained ONNX models + per-user
  calibration are the v1 design; personalisation is a post-1.0 research track.

## Build status (after Phase 5)

- Automated verification: **168 tests** across the workspace (unit,
  integration, property-based safety invariants, CLI end-to-end) — see
  [test-report.md](test-report.md) for coverage, bugs fixed during testing, and
  the remaining manual/hardware checklist.
- The desktop shell and `heimdall sim` run with a deterministic **scripted demo
  vision backend** so all interaction flows are runnable without hardware.
- The **Windows** (low-level hook, SendInput, DPAPI, overlay styles), **Linux
  X11** (XGrabKey, XTest, RandR — compile-checked for the Linux target), and
  **macOS** (CGEventTap/CGEvent via raw FFI — compile-checked for the macOS
  target) adapters are implemented behind the platform traits.
- **ONNX Runtime (`ort`) and hardware camera (`nokhwa`)** are implemented
  behind the `onnx` and `camera` Cargo features and compile-checked on Windows.
- **No model artifacts are bundled.** The live desktop runtime
  (`heimdall run` and the desktop app's real backend) is not yet wired to
  camera + ONNX end-to-end; that requires model artifacts conforming to the
  manifest contracts (`box5`, `geometry_v1`, L2CS-style gaze bins) and a
  hardware-host smoke test.
- macOS and Linux adapters are compile-checked, not hardware-tested in this
  environment; see the Phase 5 manual HIL checklist.

## Interaction

- v1 supports left click (dwell or long blink) and optional right click (wink).
  **No drag-and-drop, scrolling, gaze typing, radial menus, target snapping, or
  precision zoom.**
- Dwell-only fallback is used when a user's natural blinks overlap comfortable
  intentional blinks.
- Wink-based right click requires passing the wink setup test; many users
  cannot wink cleanly.
- Fatigue over long sessions is expected; Heimdall is designed for short
  arm → click → disarm bursts.

## Platform limits

- **Wayland:** no in-app global grabs or native pointer injection. Use a
  compositor shortcut calling `heimdall toggle`; pointer injection is
  best-effort via portal/uinput helpers (not bundled). See
  docs/07-platform-integration.md §5.
- **Fn default chord:** the default chord is `Fn+Space`. macOS exposes `Fn` to
  apps, but most Windows keyboards and X11 handle `Fn` in keyboard firmware and
  never deliver it to the OS, so `Fn+Space` cannot be observed there — set the
  OS-visible fallback `Ctrl+Alt+Space` in Settings or remap a chord.
- **Linux X11:** modifier-only chords are rejected (use `Ctrl+Alt+Space`), and
  chords containing `Fn` are rejected because `Fn` is not visible to X11;
  optional XInput2 raw-event support is future work.
- **Windows:** clicks do not reach elevated (administrator) windows unless
  Heimdall itself runs elevated; the secure desktop (UAC/lock screen) is
  unreachable by design. Some anti-cheat/EDR software may restrict low-level
  keyboard hooks or synthetic input; such games are unsupported.
- **macOS:** requires Accessibility + Input Monitoring permissions; the
  activation chord may not be detected while a password field has Secure Input
  focus; foreground monitoring on macOS currently uses the null monitor
  (foreground-change cancellation is Windows/X11 only).
- **Overlay:** transparent click-through overlays are Windows-first; Linux
  compositors without ARGB may show a degraded/no overlay. If the overlay
  click-through self-test fails, disable the overlay — tracking still works.
- **Multi-monitor:** per-display calibration is on-demand; mixed-DPI
  calibration invalidation depends on OS display-change notifications.
- **Not accessibility-certified.** Users with motor impairments or dry-eye
  conditions should evaluate carefully; a dedicated accessibility mode with
  stricter validation is future work.

## Privacy/security scope

- Not hardened against a compromised OS or same-user malware.
- No network features to attack, but the app requests high-trust OS
  permissions (keyboard hook / Accessibility) — review the source and build
  from source if that matters to you.
- Calibration history keeps up to 3 profiles in one encrypted file; deletion
  is best-effort on SSD storage (key removal + file removal).
