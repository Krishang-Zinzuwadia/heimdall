# ADR-0003: Gate all tracking behind an explicit, customizable keyboard chord

## Status
Proposed

## Context
The user specified that Heimdall should activate only when a key switch/chord is pressed (e.g., `Ctrl+Win`, possibly customizable, with `Fn+Win` as an idea), and that eye tracking should run only while active. Forces:
- Privacy: a camera that is always watching is unacceptable for a desktop utility; gaze is biometric-adjacent data.
- Battery/performance: continuous capture/inference is wasteful; disarmed state should be idle.
- Safety/Midas touch: looking is not clicking; limiting tracking/clicking to an intentional armed session removes most accidental input scenarios.
- Technical hazards: held modifier keys during activation would leak into clicks (Ctrl+click), and modifier-only chords require low-level input hooks rather than simple hotkey registration.
- Portability: global chord capture and suppression differ per OS (Windows hook, macOS event tap/TCC, X11 grabs, Wayland has none).
- Note: `Fn` is resolved in keyboard firmware on most Windows/Linux keyboards and may never reach the OS; macOS delivers it as a secondary-Fn flag. The chord model therefore supports `Fn` as a modifier and exposes it where the OS provides it, with an OS-visible fallback chord for the rest. (Default chord later set to `Fn+Space` at the user's request.)

## Decision
Adopt an explicit **gaze session** model:
- Tracking, camera access, inference, pointer movement, and click injection exist only while a session is armed. In `Disarmed`, the camera is closed and no inference runs — a hard, tested invariant.
- Activation is a user-configurable keyboard chord detected via a low-level hook/tap/raw-events mechanism, supporting modifier-only chords. Default chord: `Fn+Space` on all platforms (works where the OS exposes `Fn`, e.g. macOS; Windows/Linux keyboards that hide `Fn` in firmware should configure the OS-visible fallback `Ctrl+Alt+Space` / `Ctrl+Option`); always customizable with a non-modifier chord fallback and a tray/CLI (`heimdall toggle`) path.
- Activation mode defaults to **toggle**; **hold** (push-to-arm) is available with platform-specific caveats; latch with idle auto-disarm is optional.
- Modifier-only chords fire on **clean release** (no third key, all members released), which both prevents collisions with `Ctrl+Win+<key>` shell shortcuts and guarantees chord modifiers are physically up before tracking/clicks. Chords with a key fire on the key press edge; key events are suppressed so they do not reach the focused app. Arm completes only after all chord keys are released; the injector re-checks physical modifier state before every click.
- Disarm is always reachable (chord, `Esc` consumed while armed, tray, CLI, face-lost timeout, lock/sleep, camera unplug, display change, fault) and immediately invalidates all in-flight input via the session epoch; camera release happens ≤ 1 s.
- Wayland: activation via compositor shortcut → external `heimdall toggle` (no in-app global grab), documented as a platform limit.

## Consequences
**Positive**
- Strong privacy/consent story: the camera is on only when the user explicitly asked for it; battery/idle profile near zero.
- Cuts accidental clicking dramatically (no clicks while working normally; arm grace, chord-release, and spatial guards further reduce misfires); closes most of the Midas-touch surface without complex intent modelling.
- Session lifecycle is a clean, testable state machine with deterministic safety invariants (epoch gating, disarm-wins ordering).

**Negative**
- Adds a deliberate arm/disarm step and ~0.4–0.6 s to use; less convenient than always-on pointing (acceptable for productivity shortcut use; hold mode addresses brief use but carries modifier-suppression complexity).
- Requires high-trust OS permissions and per-platform hook implementations; low-level hooks can interact with anti-cheat/EDR; Wayland lacks native support.
- Chords can conflict with OS/app shortcuts; validation, defaults, and customization UI are necessary; `Fn`-based chords remain unsupported.
- Hold mode requires synthetic modifier suppression/cleanup and may be disabled on platforms where cleanup cannot be proven reliable.
- Complexity of disarm triggers (lock/sleep/display change/foreground etc.) must be implemented and tested carefully to avoid stale sessions.

**Revisit if**
- Continuous hands-free use becomes a primary use case (would need a separate always-armed mode with stronger safety analysis and different privacy posture).
- A platform gains reliable global chord/pointer APIs (Wayland portals) that simplify parity.
