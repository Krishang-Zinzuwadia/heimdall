# ADR-0005: Move the real OS cursor; the overlay only draws the reticle and feedback

## Status
Proposed

## Context
While a gaze session is armed, the user points with their eyes on a desktop filled with ordinary applications built for a mouse. There are two main pointer designs:
1. **Real cursor** — move the OS pointer to the gaze position; clicks are normal OS clicks at the cursor location; an overlay adds visual feedback.
2. **Virtual reticle** — draw a reticle at the gaze position without moving the OS cursor; inject clicks at that coordinate when a gesture fires.

Forces:
- Most apps rely on hover semantics: tooltips, hover menus, hover states, drag-over highlighting, `mousemove`/`mouseenter` events. Some controls only become clickable after hover.
- Desktop OSes provide cursor movement/click APIs on every platform; misusing coordinates across DPI/multi-monitor is manageable with a display adapter.
- Leaving the real cursor moving with the gaze can look "jumpy" at arm time and can fight a physical mouse if not handled.
- A virtual reticle keeps the user's original cursor position and avoids "taking over" the pointer, and could be less surprising on arm; but it breaks hover-driven UI and requires apps to receive clicks without pointer state matching.

## Decision
- Move the **real OS cursor** to the calibrated, smoothed gaze position while a session is armed; clicks are injected as ordinary OS mouse button taps at the cursor location (atomic down+up, no held state in v1).
- Draw a **click-through overlay** that only provides feedback: reticle, dwell progress ring, click flash, and small state chips (armed/tracking, looking for face, low light, release keys, recalibrate hint). The overlay never receives input, never takes focus, and is excluded from capture where the platform supports it.
- Handle coexistence with physical input explicitly: a **mouse preemption** policy pauses gaze pointer control for 1.5 s on physical mouse movement/click (session stays armed, pending gestures cancel); on arm, the pointer is not teleported until the first stable fixation, and clicks are blocked during the arm grace period.
- Keep the `PointerBackend` trait and tracker separation so a future "virtual reticle" mode remains possible, but do not build it in v1.

## Consequences
**Positive**
- Hover/tooltips/menus/hover states and ordinary app hit-testing work unchanged; clicks are standard and hard to distinguish from physical clicks for apps.
- Simpler app-side correctness (no need for apps to accept clicks where the OS cursor is not); multi-monitor/DPI handled once in the platform adapter.
- Visual feedback overlay remains independent of input, so a UI crash cannot break click safety.

**Negative**
- The cursor visibly jumps/travels to where the user looks when a session arms and as fixations change; smoothing/saccade-hold policy is required to make this feel controlled, and users must learn it.
- Physical mouse and gaze can conflict; requires preemption detection and ignoring Heimdall's own synthetic moves.
- Depends on OS input-injection permissions (macOS Accessibility, Windows UIPI/elevation limits, Wayland portal restrictions) — a virtual reticle would face the same injection constraints but still need cursor-only APIs.
- Not suitable for games reading raw cursor or applications that lock the cursor; out of scope.

**Revisit if**
- User research shows the cursor jump is unacceptable (consider optional virtual-reticle mode, or hiding the cursor and showing a merged reticle).
- Hover semantics become irrelevant for a future narrow use case (e.g., a dedicated gaze canvas or accessibility mode for apps built to support gaze).
