# 05 — Activation & Hotkeys

## 1. What the activation gate guarantees

A **gaze session** exists only while Heimdall is armed. Everything that touches the user's camera, gaze, or pointer is gated behind the activation state owned by the Controller ([01 § 6](01-architecture.md#6-activation-fsm-controller)).

Hard guarantees:

1. **C1 — Camera closed while disarmed.** No camera handle is open in `Disarmed`. (Verified by test: device enumeration / open-handle probe.)
2. **C2 — No inference while disarmed.** No frames exist to process; model code is idle.
3. **C3 — No pointer movement or clicks while disarmed.** Injector is unreachable unless state == `Tracking` and epoch current.
4. **C4 — Activation is explicit and user-configured.** A single customizable chord toggles (or holds) the session. No voice, face, or gaze can arm it; only the keyboard chord, tray/menu, or local CLI/IPC command.
5. **C5 — Arm completes only after chord release.** Even if the chord fires while modifiers are down, click eligibility begins only once the physical chord keys are released (prevents Ctrl+click modifier leaks, § 6.4).
6. **C6 — Disarm is always reachable and immediate.** The chord, `Esc`, tray "Stop", and CLI `disarm` work in every armed state; disarming cancels gestures first and closes the camera within 1 s.
7. **C7 — Arm grace.** No click may occur within `arm_grace_ms` (400 ms) of entering `Tracking`, nor before `gaze_valid_required_ms` (250 ms) of continuous valid tracking.

## 2. Chord model

A chord is described canonically as an ordered string of modifiers plus an optional non-modifier key:

```
modifiers := one or more of: Ctrl, Alt, Shift, Win, Fn
key       := optional single non-modifier key (letter, digit, F-key, Space, Tab, punctuation)
canonical := "Ctrl+Alt+Shift+Win+Fn+Key" with modifiers in fixed order, case-insensitive aliases normalised
examples  := "Fn+Space", "Ctrl+Win", "Ctrl+Alt+Space", "Ctrl+Shift+F12"
```

Rules:

- **Modifier-only chords** must contain ≥ 2 modifiers (a single modifier is never a chord).
- **Modifier + key chords** must contain ≥ 1 modifier; a bare key is rejected.
- **Forbidden in user config:** `Esc` (reserved as cancel), Ctrl+Alt+Del (secure attention), and OS-reserved combinations (validation warns and blocks known ones; a "force" override is not offered for reserved sequences that the OS will not deliver anyway).
- **Normalisation:** `Cmd`/`Command`/`Super`/`Meta` map to `Win` internally per platform (display name is platform-localised).
- **Key rollover tolerance:** a chord with key fires once all its members have been pressed together, within `chord_window_ms` (default 80 ms between first and last member); simultaneous within the OS event stream is the common case.

## 3. Defaults per platform

| Platform | Primary default | Fallback (if primary unavailable) | Notes |
| --- | --- | --- | --- |
| Windows 10/11 | `Fn+Space` | `Ctrl+Alt+Space` | `Fn` is resolved in keyboard/EC firmware on most keyboards and never reaches Windows, so `Fn+Space` only works where the keyboard/vendor driver exposes `Fn` to the OS; otherwise set the OS-visible `Ctrl+Alt+Space` fallback (or a remapped chord). Chords containing Win still get Win-suppression on trigger. |
| macOS 13+ | `Fn+Space` | `Ctrl+Option` (modifier-only) | macOS delivers `Fn` to the event tap as the secondary-Fn flag, so `Fn+Space` works without conflicts with Spotlight/`Cmd+Space` or Mission Control. |
| Linux X11 | `Fn+Space` (config default) | `Ctrl+Alt+Space` | `Fn` is not visible to X11, so the X11 listener rejects chords containing `Fn`; use the OS-visible `Ctrl+Alt+Space` (grabbable/suppressible via `XGrabKey`) or a remapped chord. `Ctrl+Super` works via XI2 raw events but is optional/best-effort. |
| Linux Wayland | compositor-configured shortcut running `heimdall toggle` | compositor shortcut | Apps cannot reliably grab global chords; see § 7 and [07 § 5](07-platform-integration.md#5-linux-wayland). The in-app hotkey field is hidden/disabled with an explanation. |

**Customisation is a first-class feature:** the settings UI has a "record chord" widget (key capture with canonical display), validation with conflict explanation, and "Reset to default". The config file is the source of truth.

## 4. Fn key caveat

The default chord is `Fn+Space`, and `Fn` is a first-class modifier in the chord model. Whether it works depends on how the platform and keyboard deliver `Fn`:

- **macOS 13+:** `Fn` is delivered to the event tap as the secondary-Fn flag (`kCGEventFlagMaskSecondaryFn`, keycode `0x3F`); `Fn+Space` works out of the box.
- **Windows 10/11:** on the vast majority of keyboards **`Fn` is handled inside the keyboard/EC firmware and is never delivered to the OS** — no application (including Heimdall's low-level hook) can observe it. `Fn+Space` only works if the keyboard/vendor driver exposes `Fn` as a real key; otherwise configure the OS-visible fallback (`Ctrl+Alt+Space`) or a remapped chord. `Ctrl+Win` remains supported for users who want it (Win suppression + clean release).
- **Linux X11:** `Fn` is not visible to X11; the X11 listener rejects chords containing `Fn` with an explicit error. Use `Ctrl+Alt+Space` or a remapped chord.
- **Fn-like gestures via remapping:** map an Fn-region key through keyboard firmware or a remapper (Karabiner-Elements on macOS, xremap/keyd on Linux; vendor software or keyboard firmware on Windows, since PowerToys Keyboard Manager cannot see `Fn` either) to emit an OS-visible chord such as `Ctrl+Alt+F13`, then set that chord in Heimdall. This keeps the guarantee that the chord is something the OS delivers and the user chose.

## 5. Activation modes

| Mode | Semantics | Use case | Default |
| --- | --- | --- | --- |
| **Toggle** | Chord press toggles armed/disarmed. Pointer is usable after the chord is fully released. | Normal productivity: arm, click a few things, disarm. | **Default** |
| **Hold** (push-to-arm) | Session is armed while the chord is held; releasing disarms immediately. | "Key switch"-like momentary activation; maximum privacy; short bursts. | Optional |
| **Latch with idle auto-disarm** | Toggle, plus auto-disarm after `auto_disarm_idle_ms` of no gesture activity (clicks/dwell) or gaze movement beyond a threshold. | Bursty hands-free work; forgetful disarm. | Optional (off by default; `auto_disarm_idle_ms = 0`) |

### 5.1 Toggle semantics (detailed)

- Chord **press** (clean chord, see § 6) in `Disarmed` → `Arming`.
- Chord press while armed (`Tracking`/`Paused`/`Arming`/`Calibrating`) → `Disarming`. If the press happens during `Arming` before `Tracking`, it cancels arm.
- A quick double-toggle (two toggles within 300 ms) is debounced: the second toggle within `toggle_debounce_ms` (250 ms) is ignored.
- Disarm via `Esc`: while armed, the configured `cancel_key` is **consumed** at the hook level (the focused app does not receive it) so `Esc` cannot also close a dialog in the target app. In `Calibrating`, `Esc` aborts calibration and disarms.
- After disarm, the pointer remains where it is (eye cursor does not "return" the physical mouse; no synthetic motion after disarm). See [06 § 8](06-interaction-and-cursor.md#8-disarm-behaviour).

### 5.2 Hold semantics

- Press and hold chord → `Arming` → (face lock, calibration ok) → `Tracking` while held; releasing any chord member → `Disarming`.
- **Modifier-leak problem in hold mode:** while the chord is physically held, physical modifiers are down, so an injected click would inherit them (Ctrl+click). Solution on platforms where the hook can suppress events (Windows low-level hook, X11 grab, macOS event tap for key+flags):
  - the HotkeyService **swallows the chord's key events** (does not deliver them to the OS) while the chord is recognised and held, so the OS never sees Ctrl/Win down;
  - the injector additionally asserts the "logical modifier state clean" predicate before injection; if the platform cannot guarantee suppression (notably macOS global modifier flags), hold mode injects a synthetic modifier-release cleanup before clicking and restores user state after — **if reliable cleanup cannot be demonstrated on a platform in M3, hold mode is disabled on that platform** and the setting explains why (toggle remains fully supported).
- Hold mode requires chord release to disarm. `Esc` still force-disarms as an emergency stop; releasing the chord after an `Esc` disarm does nothing (session already disarmed).

### 5.3 Arm/disarm lifecycle

```
Disarmed ──[chord press (toggle) / hold start]──► Arming
  Arming:  open camera ─► warm models ─► wait face lock ─► verify calibration
           wait for chord keys physically up (C5) ─► grace timer starts
  Arming ──(ready)──► Tracking  [arm_grace_ms 400]
  Arming ──(no valid calibration)──► Calibrating ──(pass/warn accept)──► Tracking
  Arming ──(cancel chord / Esc / timeout 1500 ms)──► Disarming
  Arming ──(error: camera, permission, model)──► Fault ──► Disarmed (+ toast)
  Tracking ──(face lost > 1.5 s)──► Paused ──(face back)──► Tracking (re-acquire, grace again for clicks 250 ms)
  Paused ──(face lost > face_lost_disarm_ms 10 s)──► Disarming
  Tracking/Paused/Calibrating ──(toggle chord / Esc / tray Stop / external command)──► Disarming
  any armed ──(session lock, suspend, screen off, camera unplugged, display layout change,
               permission revoked, config hotkey changed, fault)──► Disarming
  Disarming: cancel intents ─► injector idle ─► hide overlay ─► stop capture ─► close camera ─► Disarmed
```

**Arming budget:** camera open + first face lock ≤ 350 ms p95 (camera open is the slow part on some devices); arm-to-`Tracking` ≤ 600 ms p95; hard timeout 1500 ms → disarming with hint.

**Pre-warm policy:** models are loaded into RAM and warmed with a dummy tensor at app startup (no camera needed); camera is **not** opened until arm. This keeps arm fast without touching the camera in `Disarmed`.

## 6. Chord detection semantics

### 6.1 Clean release rule (toggle)

To coexist with OS and app shortcuts, a **modifier-only chord fires on release, not on press**:

1. While tracking physical keys, a *candidate chord* starts when every chord member is simultaneously down **and** no additional non-chord key was pressed while the chord was held.
2. If any additional key is pressed during the chord hold → the candidate is **canceled** (so `Ctrl+Win+D` is never mistaken for `Ctrl+Win`).
3. If the candidate is still valid when all chord members have been released (all up within `release_window_ms` = 150 ms of the first release) → emit `ChordPressed` (toggle).
4. `Esc` during calibration behaves as abort regardless.

For chords with a non-modifier key (e.g., `Ctrl+Alt+Space`): the candidate completes on the key's **press edge** once all modifiers are down; the key event is suppressed (not delivered to the focused app); modifiers released afterwards do not re-trigger. A third non-chord key cancels nothing at that point (the chord already fired), but the target app receives no chord keys.

**Key repeat:** auto-repeat events (`repeat` flag) are ignored for chord detection.

**Modifier-only vs reserved combos:** because the chord fires only on clean release, `Ctrl+Win` cannot collide with `Ctrl+Win+D`. The trade-off is one extra action (release) before arming — negligible; and it guarantees that when `Tracking` begins, the chord modifiers are physically **up**.

### 6.2 Why a low-level hook, not `RegisterHotKey`

`RegisterHotKey`-style registration works only for chords containing a non-modifier key (`MOD_CONTROL | MOD_WIN` + virtual key). It cannot register `Ctrl+Win` alone. It also cannot implement hold mode or suppress the Start menu from a Win release. A low-level keyboard hook (Windows `WH_KEYBOARD_LL`, macOS `CGEventTap`, X11 grab/XI2 raw) gives us:

- modifier-only chords and clean-release detection,
- chord key suppression (Win start menu, Space in target app, Esc while armed),
- physical modifier state for the modifier-leak guard,
- hold mode.

Platform mechanics and limitations are detailed in [07 § 2–5](07-platform-integration.md#2-windows-1011).

### 6.3 Start-menu / Super suppression (Windows, X11)

- **Windows:** when the chord is recognised and includes `Win`, the hook swallows the `Win` key-up (and the key-down while a chord candidate is in progress) so Start does not open; `Ctrl`/`Win` modifier logical state is repaired with synthetic key-up cleanup if the shell observed a Win-down (Win-down alone does not open Start). The hook returns "handled" only for chord member events while a candidate/chord is active — normal `Win+<key>` usage outside the chord passes through untouched.
- **X11:** Super is usually grabbed by the window manager for the overview; we grab the chord on the root window so our grab takes precedence while the chord is held; on release the WM does not see a complete Super tap (the chord grab differs), avoiding the overview. If the WM's global shortcut fires anyway (configuration-dependent), the settings validation suggests a non-Super chord.

### 6.4 Chord release and modifier leak

**Invariant M1:** No synthetic mouse button event may be injected while a key belonging to the activation chord is physically down. (A physically held Ctrl turns an injected left click into Ctrl+click, which can open links in new tabs, multi-select, etc.)

Enforcement:

- HotkeyService publishes an atomic `physical_modifier_mask` (updated on every key event before any handler work).
- Controller does not enter `Tracking` until the chord's keys are up (toggle mode: by construction, release-triggered; key-chord mode / hold mode: explicit wait up to 1500 ms, showing "Release activation keys" in the HUD).
- Injector's `InjectionPermit` re-reads the mask synchronously immediately before every click. If a chord modifier is down → click dropped, reason `chord_modifier_down`, HUD hint "Release keys to click".
- If the user re-presses the chord (now in `Tracking`), the toggle disarm takes priority over any click in the same tick (epoch check ordering).
- Test: property test + hardware test — hold `Ctrl` physically before clicking; never observe an injected click while Ctrl is down.

**Non-chord modifiers** (e.g., user physically holding `Shift` while blinking): not blocked — the injected click inherits it, which matches the user's intent (Shift+click). The guard only protects against the activation chord's own modifiers.

### 6.5 ERR/accessibility fallback triggers

The chord is not the only way to arm/disarm:

- Tray / menu-bar menu: "Arm gaze session" / "Stop".
- Local CLI/IPC: `heimdall toggle`, `heimdall arm`, `heimdall disarm`, `heimdall status`, `heimdall calibrate`. Local-only transport: Windows named pipe / Unix domain socket in the user's runtime dir with owner-only ACL; the desktop UI also uses this channel. Enables compositor keybindings on Wayland, accessibility switches, Stream Deck, or tests.
- Optional secondary hotkey in config (`[hotkey] secondary_chord`) for users who want an alternate keyboard gesture.

## 7. Per-platform implementation summary

Full details, permissions, and limits in [07 — Platform Integration](07-platform-integration.md).

| Concern | Windows | macOS | Linux X11 | Linux Wayland |
| --- | --- | --- | --- | --- |
| Mechanism | `WH_KEYBOARD_LL` on a dedicated thread | `CGEventTap` (session) + Carbon `RegisterEventHotKey` fallback | `XGrabKey` on root + XI2 raw events for modifier-only | none native; compositor shortcut → `heimdall toggle`, or GlobalShortcuts portal |
| Permissions | none (normal user); won't see elevated windows unless elevated | Accessibility (+ Input Monitoring) TCC | X11 access | portal dialog / user-configured binding |
| Win/Super suppression | swallow key events in hook | n/a | root grab | n/a |
| Known limits | hooks can be flagged by anti-cheat; no elevated/secure-desktop events without elevation | TCC revocation mid-session → disarm | WM conflict possible | design limitation; no in-app chord recorder |

**Elevation caveat (Windows):** a non-elevated process cannot receive low-level hook events for input directed at elevated windows? (low-level keyboard hooks do receive system-wide events, but injected input cannot reach higher-integrity windows due to UIPI). Functionally: gaze clicks will not land on elevated windows (e.g., Task Manager, UAC prompts) unless Heimdall is elevated. Recommended UX: detect foreground window integrity mismatch at click time is not reliable; instead document the limitation in Settings ("Won't click inside administrator windows") and offer an opt-in "Run as administrator" shortcut that shows the trade-off. Never auto-elevate.

## 8. Disarm triggers and precedence

Processed in this priority order by the Controller (highest first):

| Priority | Trigger | Source |
| --- | --- | --- |
| 1 | Internal fault / injector failure / permission revoked | internal |
| 2 | Session lock, suspend, screen off, user switch | OS notifications |
| 3 | Camera unplugged / capture failure | Camera service |
| 4 | `Esc` cancel key (consumed while armed) | HotkeyService |
| 5 | Toggle chord / hold release | HotkeyService |
| 6 | Tray/menu "Stop", CLI `disarm` | UI/IPC |
| 7 | Face-lost timeout (10 s), display layout/scale change, calibration deleted, hotkey config changed | Controller monitoring |
| 8 | Config `auto_disarm_idle_ms` (if > 0) | Controller timer |

On `Disarming`: cancel intent timers, cancel pending click, mark epoch stale (immediately invalidates every in-flight guard), hide overlay, release camera ≤ 1 s. `Esc`/chord/CLI disarm latency target: ≤ 100 ms to "no more input possible", camera LED off ≤ 1 s.

## 9. Camera privacy invariants (operational spec)

- **State gate:** `CameraService::open` refuses unless Controller state ∈ {`Arming`, `Calibrating`, `Tracking`, `Paused`} and a session epoch is active. The camera handle is owned by one place; no other module may open a device. Calibration/setup flows run inside an armed `Calibrating` state.
- **LED honesty:** camera is opened only when the user asked for a session; the overlay shows an armed indicator ("eyes active") whenever tracking; the tray icon changes state.
- **Frame lifetime:** frames live in the latest-frame slot and are overwritten by the next capture; the slot is cleared on disarm; no frame is written to disk in normal operation. Opt-in `debug_recording = true` records locally with a persistent HUD indicator and is off by default; recordings are never uploaded.
- **Single consumer path:** only the vision pipeline reads frames; the overlay/webview never receives frames (only reticle/state), so the UI surface for leakage is small.
- **Unplugged/externally opened device:** if open fails because another app holds the camera, report the error; do not loop-retry in the background while disarmed.
- **Flush on disarm:** in-flight frames are dropped by epoch mismatch; capture stops before device close; overlay removed from the compositor.

## 10. Customization UX

- Settings → Activation: mode (toggle/hold), chord recorder, cancel key (`Esc` default, selectable from a short list), auto-disarm idle timer (off by default), "Test chord" (shows captured events while disarmed without arming), conflict list.
- First-run onboarding: shows defaults, offers "try your chord" (chord detection test only — no camera, no arming), and explains what pressing it will do.
- Config validation: reject invalid chords with a readable error; allow the chord to be changed while armed (applies on next arm and disarms current session; requires confirmation).
- "External toggle" enabled by default so Wayland/compositor and automation work.
- `Fn` chord attempt: UI explicitly explains it isn't possible and suggests remapper path (§ 4).

## 11. Configuration

```toml
[hotkey]
chord = ""                     # "" = platform default (Fn+Space; fallback Ctrl+Alt+Space / Ctrl+Option)
secondary_chord = ""           # optional alternate
mode = "toggle"                # toggle | hold
cancel_key = "Esc"             # consumed while armed
toggle_debounce_ms = 250
chord_window_ms = 80
release_window_ms = 150
listen_when_armed = true       # chord toggles off; Esc always listened

[activation]
arm_grace_ms = 400
gaze_valid_required_ms = 250
arm_timeout_ms = 1500
face_lost_disarm_ms = 10000
auto_disarm_idle_ms = 0        # latch mode; 0 = off
allow_external_toggle = true
hide_start_menu_on_win_chord = true   # Windows

[privacy]
debug_recording = false
```

## 12. Failure modes

| Failure | Behaviour |
| --- | --- |
| Hook install fails (permission, EDR/anti-cheat conflict) | Fall back to secondary/default key chord via OS hotkey API if available; always keep tray + external toggle; show error with "change chord" action. Never run armed without a working disarm path. |
| Hook thread stalls | Watchdog: Controller treats missing heartbeats while armed as fault → disarms (safe default). |
| TCC permission revoked on macOS | Event tap disabled callback → disarm immediately + notify. |
| Camera slow to open | Arming timeout 1.5 s → disarm with hint "Camera did not start — closed by another app?" |
| Calibration missing while arming | Enter `Calibrating`; if user aborts → disarm. |
| Chord configured that conflicts with OS | Validation error before save; if it becomes reserved after an OS update, arming simply never triggers; diagnostics panel shows "last chord event" and suggest changing it. |
| Armed while display sleeps | OS notification → disarm before sleep; if missed, capture frames go black → face lost → timeout disarm. |
| Multiple Heimdall instances | Single-instance lock; second instance forwards CLI command to the primary; only one hotkey hook exists. |
| Wayland session | In-app chord field disabled; tray + compositor shortcut instructions; click features best-effort per [07 § 5](07-platform-integration.md#5-linux). |

## 13. Acceptance tests

| Test | Criterion |
| --- | --- |
| State machine conformance | Every transition matches [01 § 6](01-architecture.md#6-activation-fsm-controller) + this doc; illegal events ignored; disarm from every armed state reaches `Disarmed` ≤ 1 s |
| Camera gate probe | 10k randomized arm/disarm/event streams: camera-open call never occurs when state == Disarmed; no frame older than epoch survives |
| Chord detection matrix (per OS, unit + hardware) | Modifier-only chord fires only on clean release; third key cancels candidate; auto-repeat ignored; key chord preserves modifiers for target app? (key swallowed); Esc consumed while armed; double toggle debounced |
| Win suppression (Windows) | Ctrl+Win toggles without opening Start; Ctrl+Win+D still switches virtual desktops and does not toggle; Win+E still opens Explorer |
| Modifier leak | No injected click while any chord modifier physically down (property test + scripted hardware test with Ctrl held) |
| Hold mode | Hold engages and disarms on release; clicks while held have clean modifier state (Windows/X11); disabled on platforms where cleanup is unreliable, with UI explanation |
| Arm latency | ≥ 95% of arm attempts reach `Tracking` (face present, calibrated) ≤ 600 ms from clean chord release on reference hardware |
| Disarm latency | `Esc`/toggle: no injection possible ≤ 100 ms; camera released ≤ 1 s (p95) |
| Camera closed while disarmed | Device handle count 0 for idle periods; battery/perf check shows no camera activity |
| Crash during armed session | Process kill: camera released by OS, no stuck mouse button (atomic taps), next start Disarmed |
| Permission revocation | Revoke accessibility/input monitoring while armed → disarm within 1 s + notification |
| External CLI/IPC | `toggle`, `arm`, `disarm`, `status` work; non-owner users cannot connect; no network socket opened |
| Session lock / sleep | Lock screen or suspend while armed → disarmed; no arm on resume |
| Edge: no calibration | Arming enters `Calibrating`; abort → disarmed; pass → tracking |
| Edge: rapid chord spamming | No camera open/close thrash: toggles within 250 ms debounced; camera open happens only on a stable arm |
| Wayland | Instructions shown; compositor shortcut + `heimdall toggle` arms; no crash when in-app chord unavailable |
