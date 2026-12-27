# 10 — Privacy & Security

## 1. Principles

1. **Local-only by default.** Heimdall works offline; there is no account, no cloud, no telemetry, no analytics SDK. The core makes no network requests; only the updater (explicit/scheduled check) and optional signed model download use the network.
2. **Camera is consent-gated.** The camera is open only during an armed session (`Arming`, `Calibrating`, `Tracking`, `Paused`) and closed otherwise. The user triggers it with a physical keyboard chord, tray click, or CLI command — never by gaze, voice, or the app itself.
3. **Data minimisation.** Raw frames are transient in-memory buffers, never written to disk by default, never sent to the UI/webview. Only derived calibration coefficients and user settings persist.
4. **User control.** One action deletes all stored data; calibration and blink profiles can be viewed (diagnostics summary) and deleted individually; debug recording is opt-in with a persistent indicator.
5. **Least privilege.** Normal user process; no admin, no kernel drivers, no background service in v1. Permissions (macOS Accessibility/Input Monitoring) are requested only with an explanation and only enable what is needed.
6. **Boring, auditable implementation.** Small dependency surface, pinned versions, no obfuscation, reproducible-ish builds, signed releases.

## 2. Data map

| Data | Where it lives | Lifetime | Persisted? | Leaves device? |
| --- | --- | --- | --- | --- |
| Camera frames | RAM (latest-frame slot, capture buffers) | ≤ 2 frames (~66 ms); slot cleared on disarm | No (unless opt-in debug recording, explicit) | No |
| Landmarks / gaze / features (in memory) | RAM pipeline, ring buffers for calibration collection | Session / until overwritten | No | No |
| Raw gaze sample traces | Ring buffer (last ~5 s in memory for diagnostics) if enabled; default off (`store_gaze_samples = false`) | Seconds | No unless opt-in local debug file | No |
| Calibration profile (coefficients, feature stats, display geometry, camera id, validation metrics) | `<data-dir>/profiles/default/calibration.json.enc` encrypted with OS keystore key | Until deleted/overwritten | Yes | No |
| Blink intent profile (thresholds, baselines, test stats) | `intent.json.enc` | Until deleted/overwritten | Yes | No |
| Config (hotkey, preferences) | `config.toml` | Until edited | Yes | No |
| Logs (state transitions, error codes, durations, drop reasons; **no coordinates, no frames, no key content**) | `logs/heimdall.log` (5 × 2 MB rotation) | Rotated | Yes | No |
| Diagnostics export | User-initiated JSON (counters, timings, model ids, calibration validation metrics) | One-off file | User-chosen path | Only if user shares it |
| Crash reports | Off by default; if enabled, user reviews before send; no frames/gaze/keys | One-off | Opt-in | Opt-in only |
| Update check | Version request to update server (opt-in/auto) | Request log on server | n/a | IP + version only |

**What calibration data reveals:** the profile contains derived features and coefficients sufficient to model where the user looks (a behavioural/biometric-adjacent data set). It does not contain video images or raw face images. Still treat it as sensitive: encrypt at rest, no sync, no export except explicit user action? (No export in v1; "Export diagnostics" excludes the profile.)

## 3. Legal and compliance notes (not legal advice)

- **Gaze data and face landmarks** are likely **biometric data** under the GDPR (Art. 4(14), Art. 9) when processed to uniquely identify a person; Heimdall does not identify users, but gaze/look patterns can be sensitive (health, attention). Treat as special-category-adjacent: explicit consent for any recording/study, privacy notice, local-only processing, deletion rights.
- **BIPA (Illinois)** and similar US state laws (Texas CUBI, Washington My Health My Data) cover biometric identifiers/information; local-only processing without identification and without transmission may reduce scope but obligations around consent/retention notices can still apply if a business deploys it. Product docs should state clearly: processing is local, no biometric data is transmitted, calibration profiles are deletable.
- **App stores:** privacy labels ("Data not collected"), camera usage description, accessibility permission justification. macOS: `NSCameraUsageDescription`; Windows: no manifest declaration needed but privacy settings link.
- **Workplace/school use:** user guide should warn that monitoring or requiring Heimdall on employees/students may create legal obligations (notice/consent, works council etc.). Do not build covert/remote features.
- **Children:** not targeted; no age-gated accounts exist; docs can note it is not directed at children.
- **Open-source licences:** models/datasets may be research-only or non-commercial; audit before shipping or redistributing; include third-party notices. Gaze model licences must be compatible with distribution.

## 4. Threat model

### 4.1 Assets

- Camera stream / gaze privacy (inside the host).
- Integrity of input injection (avoid unintended clicks, avoid being used as an input-injection proxy).
- Calibration/profile data at rest.
- User's trust in permissions (Accessibility-level power).

### 4.2 Threats and mitigations

| # | Threat | Vector | Mitigation | Residual risk |
| --- | --- | --- | --- | --- |
| T1 | Another local process uses Heimdall to move the mouse/click | Local IPC abuse | IPC user-only ACL + peer-uid check; only `toggle/arm/disarm/status/calibrate` commands, **no move/click commands**; actuator lives in-process | Low: process running as the same user could call OS APIs directly anyway; Heimdall adds no new capability |
| T2 | Malicious process reads calibration/gaze data | Files/logs/IPC | Encryption at rest via OS keystore; user-only ACL (0700 data dir); logs exclude gaze coordinates; no sample traces by default | Same-user malware can access keystore in some cases (DPAPI user scope); acceptable local threat model |
| T3 | Remote attacker | Network | No listening sockets; updater signed; no remote content in webview; CSP; no telemetry | Update supply chain (T7) |
| T4 | Camera activated without user action ("camera creep") | Bug or malicious trigger | Hard state gate; single camera opener; epoch invariants; tray/HUD indicator; camera-open probe tests in CI; no auto-arm on start/update/resume | Low (tested invariant) |
| T5 | False/forced clicks on dangerous UI (e.g., "Delete", "Send", password prompts) | Involuntary blink, drift, ray error | Arm gating + grace + spatial/cooldown guards + chord-release + no-auto-repeat rule; clicks are atomic; user must arm deliberately; docs advise not to arm while hovering destructive controls? (the user controls aim; guards reduce accidents) | Medium: gaze error means a click may land on the wrong nearby element. User-facing warning: "Heimdall is not a precision device; verify before clicking destructive actions." |
| T6 | Spoofing the user's face (video replay, photo, another person) to drive clicks while armed | Physical or screen-presented face | Activation requires the physical keyboard chord (attacker at the device already has control); calibration is per setup; no anti-spoof liveness in v1 (noted as limitation; add blink-liveness check if remote-trigger features are ever added) | Low in local threat model; revisit if remote activation ever exists |
| T7 | Supply-chain compromise (models, dependencies, updates) | Tampered ONNX file, dependency CVE, unsigned update | Models verified against SHA-256 manifest; pinned dependency versions + audit; signed releases + signed update manifests; no dynamic model loading from untrusted paths; model directory permissions | Medium standard software risk |
| T8 | Permission abuse / over-broad request | macOS Accessibility is powerful | Request only when hotkey feature is used; explain in UI; no keylogging beyond chord detection (we inspect only configured chord keys, Esc, modifier state; other key contents are not logged or stored); code review of tap callback; no keyboard history buffers | Low–Medium (permission is inherently powerful; open-source build helps trust) |
| T9 | Shoulder-surfing cursor reveals gaze | Visible pointer movement | Inherent to product; disarm gesture; cursor stays still when not armed; optional "hide pointer motion"? not v1 | Inherent, documented |
| T10 | Data remanence (deleted profiles recoverable) | Disk | Encrypted blobs + OS keystore key deletion; best-effort overwrite of small files (not guaranteed on SSD); docs say delete is best-effort | Low |
| T11 | Denial of service / nuisance: hotkey hook blocks user input | Bug in suppression | Suppress only configured chord/Esc/candidate keys, with timeouts; never swallow on errors; watchdog disarms; "panic" tray/CLI disarm | Low (tested) |
| T12 | Injection into higher-integrity windows | UIPI | Cannot by OS design; documented limitation; never auto-elevate | None (not possible) |
| T13 | Secure input / password fields (macOS) | Kernel secure input blocks event taps | Chord may not be detected in secure input; tray/CLI disarm available; clicks still allowed only while armed; disarm on secure input? Could disarm when secure input detected (`IsSecureEventInputEnabled`) to avoid stray clicks near prompts | Add: disarm when macOS secure input turns on (verify feasibility in M3) |

### 4.3 Non-goals (security)

- Detecting or preventing other apps from injecting input.
- Protecting against a compromised OS/root attacker.
- Anti-cheat compatibility.
- Liveness/anti-spoof verification.

## 5. Least-privilege and permission design

- **Windows:** no elevation; hook + `SendInput` work as a normal user. Optional "Run as administrator" only via explicit Settings action, with explanation that elevated windows otherwise ignore injected clicks.
- **macOS:** Accessibility + Input Monitoring are required for the event tap; explain, link to System Settings, check on every arm; if revoked → disarm. Do not request Screen Recording. Non-sandboxed hard-runtime app, Developer ID signed, notarized. Camera permission requested the first time a session arms; we may proactively call the request API during onboarding with explanation.
- **Linux X11:** no special permissions; don't require root.
- **Wayland:** portal consent dialog per session where RemoteDesktop is used; optional uinput helper is a separate opt-in package with clear udev rule documentation — never install silently.
- **No kernel modules, no background services, no launch daemons** in v1.
- **Auto-update** only over TLS with signature verification; update check can be disabled.

## 6. Storage security

- Data directory created with user-only permissions (Windows %APPDATA%\Heimdall ACL current user only; macOS `~/Library/Application Support/Heimdall` 0700; Linux `~/.local/share/heimdall` 0700).
- Calibration/intent profiles encrypted with AEAD (ChaCha20-Poly1305 or AES-256-GCM) using a random key stored in the OS keystore:
  - Windows: DPAPI (per-user) or Windows Credential Manager;
  - macOS: Keychain item (app-specific, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` note: no iCloud sync);
  - Linux: libsecret/Secret Service where available; fallback: user-only ACL file with a clear warning in diagnostics (data is derived, not raw).
- Keystore loss (e.g., profile moved to another machine): decrypt fails → treat as no calibration → prompt recalibrate; never fail silently.
- Logs: no key content, no gaze coordinates, no participant identifiers; timestamps + event codes + durations + counters only.
- Debug recording (`debug_recording = true`): off by default; explicit confirmation when enabling; persistent red "REC (local only)" indicator in overlay; stored in a clearly named local folder; auto-off if session crashes or on restart (do not resume recording automatically); delete button.

## 7. Logging, diagnostics, and telemetry

- Default: local log file only (rotate 5 × 2 MB).
- Diagnostics export: user-initiated JSON containing counters/timings/model names/calibration validation metrics (not coefficients, not coordinates, not frames).
- No automatic crash upload. If the user chooses "Save crash report", the file is local and reviewed by the user before sharing.
- Update check: if enabled, requests latest version metadata; document the request contents in the privacy notice.

## 8. Secure development and supply chain

- Dependencies: minimal set, pinned via lockfile, `cargo audit`/`npm audit` in CI, review new dependencies (especially platform/hook crates).
- ONNX models: only load from the app's models directory; verify SHA-256 against the embedded manifest before loading; manifest is part of the signed bundle. No user-provided model loading in v1 (extension point for future advanced users documented separately with warning).
- Release signing: Authenticode (Windows), Developer ID + notary (macOS), signed Linux packages/checksums. Reproducible builds desirable (document toolchain versions).
- Tauri allowlist: only needed commands exposed; no shell/fs access for the webview beyond app assets; CSP default-src 'self'; no remote URLs.
- Code review checklist includes: new IPC commands, new file writes, changes to hook suppression logic, changes to injection guards, new network calls (should be none in core).

## 9. Incident response

- **Safety incident (false click / camera on while disarmed):** treat as S1; reproduce with a test; if architectural, update guard invariants and add property tests; notify users in release notes if the issue shipped.
- **Permission or antivirus false positive:** provide a signed build, documentation page explaining hooks/injection; consider alternate chord path.
- **Model licence or data issue:** remove/replace the asset, invalidate dependent calibration fingerprint (model version change forces recalibration), release notes.
- **Vulnerability report:** private security contact in the repo (SECURITY.md), acknowledge, assess against threat model, patch + advisory.

## 10. Acceptance checklist (privacy & security)

| Check | Criterion |
| --- | --- |
| No network traffic in normal operation | Packet capture during arm/click/disarm shows zero outbound connections (except opt-in update check) |
| Camera closed while disarmed | Probe test + manual LED check over 1 hour idle |
| Frame persistence | Default config: no video/image files written anywhere during sessions (filesystem watch test) |
| Data deletion | "Delete all data" removes data dir + keystore entry; relaunch shows fresh state; calibration prompt appears |
| Encryption at rest | Profile files unreadable without keystore; tampering detected (AEAD failure → treat as missing) |
| Log redaction | Logs contain no coordinates, no key names outside chord/Esc, no image data (grep test) |
| IPC hardening | Non-owner/same-user-other-process attempts: non-owner denied; command surface matches whitelist; no move/click command |
| Hook restraint | Only configured chord keys, candidate keys, Esc consumed; non-chord keys delivered unchanged (key-event pass-through test) |
| Model integrity | Corrupted/tampered ONNX fails hash check and refuses to load (arm blocked with clear error) |
| Permissions UX | Denial/revocation paths tested on Windows/macOS; deep links correct; disarm on revocation |
| Debug recording | Off by default; enabling requires confirmation; persistent indicator; no auto-resume after restart |
| Webview hardening | CSP active; no remote content; Tauri commands whitelist test |
| Dependency audit | Clean audit (or documented accepted advisories) at release |
