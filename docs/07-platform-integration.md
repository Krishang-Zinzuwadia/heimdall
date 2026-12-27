# 07 — Platform Integration

Platform adapters live in `heimdall-platform`, one module per OS, behind the traits from [01 § 4.3](01-architecture.md#43-interfaces--seams). Feature parity is tiered:

- **Tier 1 (must):** Windows 10/11, macOS 13+.
- **Tier 2 (should):** Linux X11.
- **Tier 2 best-effort (could):** Linux Wayland, with documented limits.

Reference development platform: Windows (the current dev machine). Each milestone's cross-platform gate is in [09 § 8](09-evaluation-and-testing.md#8-acceptance-gates-per-milestone).

## 1. Capability matrix

| Capability | Windows | macOS | Linux X11 | Linux Wayland |
| --- | --- | --- | --- | --- |
| Global chord incl. modifier-only | Low-level keyboard hook | CGEventTap (+ RegisterEventHotKey fallback) | XGrabKey + XI2 raw | Compositor shortcut → CLI, or GlobalShortcuts portal |
| Suppress chord keys / Esc / Win | Yes (hook returns handled) | Yes (tap can drop key events; modifier flags tricky — hold mode caveat) | Yes (grab) | No (compositor owns) |
| Pointer move | `SendInput`/`SetCursorPos` | `CGEventPost` (mouse move) | XTest `XTestFakeMotionEvent` | RemoteDesktop portal / ydotool (helper) |
| Atomic click | `SendInput` mouse left/right down+up | `CGEventPost` down+up | XTestFakeButtonEvent | RemoteDesktop portal `NotifyPointerButton` / ydotool |
| Click-through topmost overlay | Layered + transparent + toolwindow + noactivate | Non-activating panel, ignoresMouseEvents, level floating | Override-redirect + empty input shape | Layer-shell (wlroots) only; GNOME: none / limited |
| Permissions needed | None (elevation only for elevated targets) | Accessibility + Input Monitoring (+ Camera) | X11 session access | Portal consent / udev helper |
| Packaging | MSI/NSIS via Tauri, Authenticode | DMG/.app, notarized, hardened runtime | AppImage/deb (Tauri) | same |

## 2. Windows 10/11

### 2.1 Hotkey capture

- `SetWindowsHookExW(WH_KEYBOARD_LL, ...)` on a dedicated thread with a message loop. Callback must be fast (no locks, no I/O): post events to the HotkeyService channel; return `1` to swallow handled keys (`Win` during chord candidate, chord key, `Esc` while armed).
- Track physical modifier state in the callback from `WM_KEYDOWN/WM_KEYUP` and `WM_SYSKEYDOWN/WM_SYSKEYUP` for `VK_LCONTROL/RCONTROL/LMENU/RMENU/LSHIFT/RSHIFT/LWIN/RWIN`, exported as an atomic mask.
- Detect chord per [05 § 6](05-activation-and-hotkeys.md#6-chord-detection-semantics). For the Win chord: swallow the `Win` up/down events while a candidate is active; if the shell already saw `Win` down, emit a synthetic `Win` key-up (via `SendInput`) during cleanup so Start doesn't open later. Never swallow non-chord keys.
- Fallback: if the hook cannot be installed (rare; security software), use `RegisterHotKey` for the key-chord variant and surface a clear message; modifier-only chords are unavailable in that mode.
- Limitations to document and test:
  - Low-level hooks are system-wide but can be observed by anti-cheat/EDR; some games/anti-cheat may block or flag them. Out of scope to support protected games; do not install hooks selectively by process.
  - Elevated (admin) windows: hook callbacks still receive events for most cases, but injected input cannot reach a higher-integrity window (UIPI). Document: "clicks won't land in administrator/elevated windows unless Heimdall runs as administrator"; optional Settings link to relaunch elevated (not automatic; shows trade-off).
  - Secure desktop (UAC, lock screen, Ctrl+Alt+Del): no input.
  - Sticky Keys / Filter Keys: our synthetic cleanup must not corrupt OS accessibility state; restore modifier state with explicit key-up only if a synthetic key-down was sent; test with Sticky Keys on.
- Watchdog: the hook thread heartbeats every 100 ms; if missed while armed, Controller disarms.

### 2.2 Pointer and clicks

- `SetCursorPos` or `SendInput` with `MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE` normalised to `0..65535` over the **virtual screen** (multi-monitor: use `MOUSEEVENTF_VIRTUALDESK` with the virtual desktop rect; on mixed DPI, absolute normalisation over virtual desktop is in physical pixels — prefer `SetCursorPos` in logical? `SetCursorPos` uses physical pixels; the app is Per-Monitor DPI Aware v2 (`SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)`), and tracker coordinates are logical per display → adapter converts logical → physical using each display's scale before moving. Verify in M3 with 150% + 100% mixed setup).
- Clicks: `SendInput` `MOUSEEVENTF_LEFTDOWN/UP` (or `RIGHTDOWN/UP`), `dwExtraInfo` tag to identify our own injected events (helps mouse-preemption ignore our movements!). **Important:** mouse preemption detection uses `SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE)` or a polling/cursor-position compare; ignore cursor moves that match our own last injected target within ±2 px, otherwise our own commands look like physical mouse movement.
- Foreground change detection: `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` (out-of-context, on the same message thread or a dedicated one), deliver to Controller.

### 2.3 Overlay

- Tauri window configured with: `transparent`, `decorations: false`, `skipTaskbar`, `alwaysOnTop`, `focus: false`, `shadow: false`; then native extra flags via the `windows` crate: `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` and `WS_EX_NOREDIRECTIONBITMAP` avoided while transparent WebView composition is needed — verify rendering path (WebView2 transparent window on layered windows works; test early in M2/M3).
- Position via `SetWindowPos` with `SWP_NOACTIVATE`; `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` for capture exclusion (opt-in default on; note it makes the overlay invisible in screen shares).
- Per-monitor DPI: listen to `WM_DPICHANGED` / `WM_DISPLAYCHANGE` → disarm on layout/scale change ([05 § 8](05-activation-and-hotkeys.md#8-disarm-triggers-and-precedence)).
- Topmost maintenance: re-assert `HWND_TOPMOST` on a low-frequency timer / foreground events (Win11 may push other topmost windows); never activate.

### 2.4 Permissions, packaging

- Camera privacy: Windows Settings → Privacy & security → Camera → "Let desktop apps access your camera"; if camera open fails, detect and link (`ms-settings:privacy-webcam`). Physical shutter / camera disable switch → error message.
- No admin required for normal use.
- Tauri bundler: NSIS (per-user install) and MSI (optional). Authenticode signing of exe and installer (SmartScreen). Single-instance plugin. Auto-start optional (off by default; if enabled, start disarmed in tray).
- WebView2 runtime: Tauri bootstrapper handles install; offline installer preferred.
- Antivirus/EDR false positives on keyboard hook + input injection: sign binaries, avoid obfuscation, submit for whitelisting; document purpose in UI and README.

## 3. macOS 13+

### 3.1 Hotkey capture

- Primary: `CGEventTapCreate(kCGSessionEventTap, kCGHeadInsertEventTap, kCGEventTapOptionDefault, mask, callback, userInfo)` with mask for `keyDown`, `keyUp`, `flagsChanged`, `tapDisabledByTimeout`, `tapDisabledByUserInput`. Run loop on a dedicated thread. Re-enable the tap on timeout; on `tapDisabledByUserInput` (permission revoked) → disarm + notify.
- Requires **Accessibility** permission (`AXIsProcessTrustedWithOptions`) for the tap; on macOS 10.15+ keyboard event taps may also need **Input Monitoring** (`CGPreflightListenEventAccess` / `CGRequestListenEventAccess`). Check both at startup and on arm; surface a wizard with deep links to System Settings → Privacy & Security → Accessibility / Input Monitoring.
- `flagsChanged` gives modifier flags; detect modifier-only chords from the flags delta (with the caveat that other apps also see modifier state changes; we cannot "suppress" a bare modifier press being seen by others, but we can swallow keyboard events while armed). For modifier-only chords, fire on clean release as usual. Hold mode: because physical modifiers influence synthetic clicks globally (CGEvent flags are per-event! — set `event.flags = []` on injected mouse events to strip modifiers), clicks can be injected with clean flags even while modifiers are physically held. Use explicit `CGEventSetFlags(event, 0)` on all synthetic mouse events on macOS; then the modifier-leak guard is belt-and-braces. Verify in M3.
- Fallback for key chords: `RegisterEventHotKey` (Carbon) needs no tap and no Accessibility beyond standard? (Event hotkeys still work; suppress of Space requires tap—fallback accepts that the key is delivered to the app).
- `Esc` consumption while armed: tap returns NULL for `keyDown` of Escape when armed and not in calibration UI.

### 3.2 Pointer and clicks

- Move: `CGEventCreateMouseEvent(nullptr, kCGEventMouseMoved, point, kCGMouseButtonLeft)` + `CGEventSetFlags(event, 0)` + `CGEventPost(kCGHIDEventTap, event)` (or `kCGSessionEventTap`). Use CGEvent for moves rather than `CGWarpMouseCursorPosition` (warp can suppress mouse-moved events and interacts oddly with tablets).
- Click: `kCGEventLeftMouseDown` + `kCGEventLeftMouseUp` with flags cleared, posted 20–80 ms apart; coordinates in global display points (top-left origin of the primary display; CoreGraphics global coordinates use top-left origin — confirm with multi-display negative origins test).
- Coordinates are in **points** (logical); trackpad scaling/Retina requires no extra conversion. Displays with "scaled" resolutions: the app sees the scaled logical resolution; calibration uses the same → consistent.
- Foreground change: `NSWorkspace.shared.notificationCenter` `didActivateApplicationNotification` / `NSWorkspaceDidActivateApplicationNotification`.
- Permission checks: `CGPreflightPostEventAccess()` (Accessibility) before arming; denial → setup wizard; the overlay and calibration UI are normal app windows.

### 3.3 Overlay

- Tauri transparent window + native tweaks in a small Swift/ObjC shim or via `objc2`/`cocoa` crates: `NSPanel` subclass, `styleMask: [.borderless, .nonactivatingPanel]`, `level = .floating` (or `.statusBar` if needed above menus; choose `.floating`), `isOpaque = false`, `backgroundColor = .clear`, `ignoresMouseEvents = true`, `collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]`, `hasShadow = false`, `hidesOnDeactivate = false`.
- `NSWindow.sharingType = .none` to exclude from screen capture (verify behaviour with screen recording permission states).
- Camera: `NSCameraUsageDescription` in Info.plist; non-sandboxed Developer ID distribution preferred (sandbox + global Accessibility tap is awkward; if sandboxed, entitlements for camera + accessibility client are not allowed to disable sandbox — therefore **ship non-sandboxed**, hardened runtime, notarized, with clear privacy copy; decide final posture in M3).
- Bundle: `.app` in DMG, `codesign --deep --options runtime`, `notarytool` submit/staple. Auto-update via Tauri updater (signed).
- Launch at login: `SMAppService.mainApp` (macOS 13+), off by default.

### 3.4 Known macOS limits

- TCC permission can be revoked at any time; the event tap gets disabled → immediate disarm.
- If the app is rebuilt/re-signed with a different identity, TCC permissions reset; production builds must keep a stable signing identity.
- Secure Input (password fields): secure input blocks keyboard event taps from seeing keystrokes, so the activation chord may not be detected while a password field holds secure input focus. Synthetic mouse clicks still work, but Heimdall should disarm when secure input becomes active to avoid stray clicks near prompts (verify `IsSecureEventInputEnabled` detection in M3). Tray/CLI disarm remain available. Document this limit for users.
- Cannot suppress modifier flag changes for other apps in hold mode; mitigated by per-event flags cleared on synthetic mouse events.

## 4. Linux X11

### 4.1 Hotkey capture

- Connect to the X server with `x11rb` (or `xcb`). Open a dedicated connection.
- **Key chords (X11 default `Fn+Space` when `Fn` is exposed; otherwise the OS-visible fallback `Ctrl+Alt+Space` — X11 rejects chords containing `Fn`):** `XGrabKey(keycode, ControlMask | Mod1Mask, root, owner_events=False, GrabModeAsync, GrabModeAsync)` on the root window; receive `KeyPress` on our connection; ignore auto-repeat; the grab consumes the key so it is not delivered to the focused app; modifiers remain physically held, so tracking/click eligibility waits for their release (C5). `BadAccess` from `XGrabKey` means another client owns the combo — report a conflict and suggest another chord.
- **Modifier-only chords (optional, best-effort `Ctrl+Super`):** `XGrabKey` with `AnyKey` triggers on any key pressed while the modifiers are held, not on modifier presses alone. Instead, select **XInput2 raw events** (`XI_RawKeyPress`/`XI_RawKeyRelease`) on the root window to track the chord keycodes and fire on clean release. Raw events are not consumed, so the window manager may still react to a Super tap (e.g., open the overview) and the chord cannot be suppressed. X11 rejects chords containing `Fn` because `Fn` is not visible to X11; the OS-visible fallback is the key chord `Ctrl+Alt+Space`, and `Ctrl+Super` is documented as optional/best-effort.
- Detect conflicts: `BadAccess` from any `XGrabKey` attempt → report conflict and suggest another chord.
- `Esc` while armed: another grab on Escape keycode on root only while armed (grab → consume → disarm → ungrab). Verify it doesn't conflict with compositor's Esc (root grab consumes; it's temporary).
- Wayland-in-X11 (XWayland): XGrabKey only sees X11 clients, not native Wayland windows; chord may not work depending on compositor focus — treat as best-effort; recommend native X11 session for full support; document.

### 4.2 Pointer and clicks

- `XTestFakeMotionEvent(dpy, screen, x, y, CurrentTime)` and `XTestFakeButtonEvent(dpy, button, True/False, CurrentTime)` + `XFlush`. Coordinates: root window absolute pixels; multi-monitor via Xinerama/RandR screen layout: virtual desktop root coordinate space; logical scaling depends on compositor (X11 has no per-monitor fractional scaling natively; Xft.dpi may apply globally) — use XRandR monitor geometry as logical coords, convert if needed.
- Foreground change: X11 properties `_NET_ACTIVE_WINDOW` on root (listen PropertyNotify on root with SubstructureNotify) via EWMH; fallback to focus events.
- Cursor warping causes motion events that look like physical mouse: same own-injection tagging problem; on X11 tag by comparing against last injected position and timing (or `XWarpPointer` doesn't generate events? XTest motion generates motion events; ignore motion within ±2 px of our last target within 100 ms).

### 4.3 Overlay

- Transparent ARGB visual window (`XRender`/32-bit visual), override-redirect, `XShapeCombineRectangles` input region empty (click-through), `_NET_WM_STATE_ABOVE`, `_NET_WM_STATE_SKIP_TASKBAR`, `_NET_WM_WINDOW_TYPE_UTILITY`/`_NOTIFICATION`; set `XSelectInput` to ignore pointer events. Or use a WebKitGTK/WebView window with transparent background; Tauri's Linux webview (WebKitGTK) transparency support needs validation; **fallback**: draw the reticle in a tiny Rust-rendered overlay (e.g., `tiny-skia` → `wl_shm`/XImage) independent of the webview. Decide in M3 spike; prefer webview if transparency is stable.
- Compositor without compositing (no ARGB): overlay falls back to a small solid reticle window or is disabled; tracking still works (HUD in tray only). Document.
- Screen capture exclusion: not standard on X11; skip.

### 4.4 Packaging

- AppImage + `.deb` (Tauri), static-ish deps; note WebKitGTK version requirement (Ubuntu 22.04+, Fedora 36+).
- No special permissions for X11 (user's X session).
- Camera via V4L2; ensure user in `video` group (usually yes via session ACLs).

## 5. Linux Wayland

Wayland deliberately does not allow arbitrary global grabs or pointer injection. Do **not** pretend parity. v1 plan:

| Function | Wayland approach | Status |
| --- | --- | --- |
| Activation | User binds a compositor/desktop shortcut to `heimdall toggle` (CLI over local IPC). GNOME: Settings → Keyboard → Custom Shortcuts; KDE: System Settings → Shortcuts → Custom. Optional `xdg-desktop-portal` `GlobalShortcuts` portal where available (KDE/GNOME newer versions, user consent dialog). | Supported, via external trigger |
| Gesture suppression while armed (Esc) | Cannot grab globally; the compositor shortcut toggles again to disarm; tray Stop works. Do not claim Esc is consumed. | Limited |
| Pointer move/click | Options: (a) `xdg-desktop-portal` RemoteDesktop + ScreenCast portal session: `NotifyPointerMotion`, `NotifyPointerButton` — user consents via portal dialog; limited to portal-managed; latency acceptable? validate. (b) optional helper using `/dev/uinput` via `ydotool`-style daemon (requires udev rule/root setup, separate opt-in package, not bundled); (c) unsupported. | Best effort (a), opt-in (b) |
| Overlay | `wlr-layer-shell` on wlroots compositors (sway, Hyprland, etc.); GNOME/Mutter has no layer-shell → no reticle overlay (HUD via tray/notifications) | wlroots yes; GNOME no |
| Camera | PipeWire/V4L2 via portal or direct V4L2 — direct works (flatpak needs portal) | Works |
| Packaging | Flatpak (portals) / native package + compositor shortcut instructions | Neutral |

**Go/no-go (M3 spike):** if portal RemoteDesktop input works reliably on GNOME 46+/KDE 6 (pointer + clicks within latency budget, consent UX acceptable), ship Wayland as "beta" with overlay only on wlroots; otherwise mark Wayland **unsupported for pointer injection** and document the compositor-shortcut activation + tray as available, with no misleading UI. Never ship a half-working injector silently.

## 6. Coordinate systems and displays

- **Internal coordinate space:** logical desktop pixels, top-left origin, primary display at (0,0), displays may have negative origins (left/above primary). Display list from platform adapter:
  - Windows: `EnumDisplayMonitors` + `GetDpiForMonitor` (per-monitor DPI v2), virtual screen bounds.
  - macOS: `NSScreen.screens` (frame in points, origin bottom-left → convert to top-left virtual space: `y' = primaryHeight − y − height` using the primary screen's frame; note screens may have different scale factors and origins).
  - X11: XRandR monitors + root geometry; logical == pixels (unless compositor applies scaling).
  - Wayland: logical layout from wl_output/portal where available.
- **Display ID stability:** Windows `\\.\DISPLAYn` / monitor device path (stable across reboots for the same port, changes if cable moves); macOS `CGDirectDisplayID` (changes on reboot sometimes; combine with name+size in fingerprint); X11 XRandR output name (e.g., `HDMI-1`) + size.
- **Locked coordinate units:**
  - Tracker, calibration, config: logical px per OS.
  - Injector: converts logical → platform API units (Windows physical pixels with DPI awareness; macOS points == logical; X11 root pixels).
  - Overlay: positioned in logical px; webview CSS px match logical.
- **Layout change handling:** subscribe to display add/remove/change notifications (Windows `WM_DISPLAYCHANGE` + DPI change, macOS `NSApplicationDidChangeScreenParametersNotification`, X11 RandR events). Any change → disarm; calibration fingerprint re-evaluated at next arm.
- **DPR/scale mismatch tests:** 100%, 125%, 150%, 175%, mixed multi-monitor, negative-origin monitor; Retina macOS scaled modes.

## 7. Permission and first-run UX

Per-platform first-run wizard (in settings UI):

1. Camera: explain purpose ("only opened while a gaze session is active"), request/preflight; on failure show OS-specific instructions + deep link.
2. Global chord: Windows/macOS explain hook/permission; macOS opens System Settings → Privacy & Security → Accessibility (+ Input Monitoring) with instructions and a "Re-check" button; explicit copy: "Heimdall needs this to detect your activation shortcut and to move the pointer/click. It only acts while a session is armed."
3. Calibration: run full calibration ([03](03-calibration.md)).
4. Blink setup: run guided blink profile ([04 § 8](04-blink-and-intent.md#8-per-user-blink-setup)).
5. Practice: an in-app sandbox (big buttons) to try arm → dwell → long blink → disarm, showing what feedback looks like.

Permission loss while running: detect on arm and via OS callbacks; if lost while armed → disarm + notification.

## 8. Security of IPC and IPC surface

- Local IPC only: Windows named pipe `\\.\pipe\heimdall-<user-sid-hash>` with user-only DACL; macOS/Linux Unix domain socket in user-private dir (`$XDG_RUNTIME_DIR/heimdall.sock`, mode 0600) and socket directory 0700; verify peer UID via `SO_PEERCRED` / `LOCAL_PEERCRED` where available (same user only).
- Commands: `toggle`, `arm`, `disarm`, `status`, `calibrate`, `recalibrate`, `shutdown`. No arbitrary config mutation over IPC except via the UI path; no "move pointer" or "click" commands exposed to IPC (prevents other local processes using Heimdall as an input injector).
- No network listeners. Updater uses signed manifests.
- Tauri: restrict commands exposed to the webview to the minimum; CSP; no remote content loaded; overlay webview runs only local assets.

## 9. Packaging, updates, releases

- Signed installers for Windows/macOS; checksums + signature on updates (Tauri updater). Models bundled with SHA-256 manifest; optional signed model download on demand only if license permits redistribution (verify before shipping; otherwise bundle).
- Version compatibility: calibration profile schema version; migration or invalidate gracefully (prompt recalibrate if `feature_version` or model version changed).
- Crash reporting: opt-in only (no biometric data, no screen contents, no frames).

## 10. Platform acceptance matrix (M3)

| Test | Windows | macOS | X11 | Wayland |
| --- | --- | --- | --- | --- |
| Arm from default chord (no Start menu / overview side effects) | required | required | required | via compositor shortcut |
| `Esc` cancel consumed while armed | required | required | required | not possible (documented) |
| Pointer move + left click in normal apps | required | required | required | beta if portal works |
| Click blocked in elevated window / secure input handled | documented + test | documented + test | n/a | n/a |
| Overlay transparent, click-through, topmost, no focus steal | required | required | required (composited) | wlroots layer-shell or none |
| Mixed-DPI multi-monitor cursor accuracy | required | required (Retina + external) | required (XRandR) | best effort |
| Permission denial/revocation handling | required | required | n/a | portal denial |
| Install/uninstall clean, single instance, auto-start optional | required | required | required | required |
| Crash/armed-session cleanup (camera released, no stuck click) | required | required | required | required |
