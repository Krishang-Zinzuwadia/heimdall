//! Linux X11 platform adapters (Phase 4): passive key grabs for the activation
//! chord, XTest pointer/click injection, RandR display enumeration, and an
//! input-focus foreground monitor.
//!
//! Wayland sessions cannot be supported by in-app grabs or injection; the
//! desktop/CLI must use a compositor shortcut calling `heimdall toggle` and a
//! portal/uinput helper (see docs/07-platform-integration.md §5). The platform
//! factories fall back to no-op backends when `WAYLAND_DISPLAY` is detected.

use crate::{
    ChordListener, DisplayInfo, DisplayProvider, ForegroundMonitor, ListenerConfig, PlatformError,
    PointerBackend,
};
use heimdall_core::chord::{Chord, Key, Modifier, ModifierMask, NamedKey};
use heimdall_core::chord_detector::ChordAction;
use heimdall_core::intent::ClickButton;
use heimdall_core::tracker::{DisplayRect, Point};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as RandrExt;
use x11rb::protocol::xproto::{self, GrabMode, ModMask, Window};
use x11rb::protocol::xtest::ConnectionExt as XTestExt;
use x11rb::rust_connection::RustConnection;

const EVENT_BUTTON_PRESS: u8 = 4;
const EVENT_BUTTON_RELEASE: u8 = 5;
const EVENT_MOTION_NOTIFY: u8 = 6;

fn keysym_for_key(key: Key) -> Option<u32> {
    match key {
        Key::Char(c) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase() as u32),
        Key::Char(c) => Some(c as u32),
        Key::Named(named) => Some(match named {
            NamedKey::Space => 0x0020,
            NamedKey::Tab => 0xFF09,
            NamedKey::Enter => 0xFF0D,
            NamedKey::Backspace => 0xFF08,
            NamedKey::Delete => 0xFFFF,
            NamedKey::Home => 0xFF50,
            NamedKey::End => 0xFF57,
            NamedKey::PageUp => 0xFF55,
            NamedKey::PageDown => 0xFF56,
            NamedKey::Up => 0xFF52,
            NamedKey::Down => 0xFF54,
            NamedKey::Left => 0xFF51,
            NamedKey::Right => 0xFF53,
            NamedKey::Escape => 0xFF1B,
            NamedKey::Function(n) => 0xFFBD + n as u32,
        }),
    }
}

fn keysym_keycodes(conn: &RustConnection, keysym: u32) -> Vec<u8> {
    let setup = conn.setup();
    let min = setup.min_keycode;
    let max = setup.max_keycode;
    let count = max.saturating_sub(min).saturating_add(1);
    if count == 0 {
        return Vec::new();
    }
    let reply = match xproto::get_keyboard_mapping(conn, min, count) {
        Ok(cookie) => match cookie.reply() {
            Ok(reply) => reply,
            Err(_) => return Vec::new(),
        },
        Err(_) => return Vec::new(),
    };
    let per = reply.keysyms_per_keycode.max(1) as usize;
    let mut out = Vec::new();
    for (idx, chunk) in reply.keysyms.chunks(per).enumerate() {
        if chunk.iter().any(|&sym| sym == keysym) {
            let keycode = min + idx as u8;
            if keycode <= max {
                out.push(keycode);
            }
        }
    }
    out
}

fn chord_mod_mask(chord: &Chord) -> ModMask {
    let mut mask = ModMask::from(0u16);
    for modifier in chord.modifiers() {
        mask |= match modifier {
            Modifier::Ctrl => ModMask::CONTROL,
            Modifier::Alt => ModMask::M1,
            Modifier::Shift => ModMask::SHIFT,
            Modifier::Win => ModMask::M4,
            // Fn has no X11 modifier mask; chords using Fn are rejected in `start`.
            Modifier::Fn => ModMask::from(0u16),
        };
    }
    mask
}

/// Grabs the chord key both cleanly and with CapsLock/NumLock active.
fn grab_key_with_lock_variants(
    conn: &RustConnection,
    root: Window,
    keycode: u8,
    mask: ModMask,
) -> Result<(), PlatformError> {
    let extra = [ModMask::from(0u16), ModMask::LOCK, ModMask::M2, ModMask::LOCK | ModMask::M2];
    for add in extra {
        xproto::grab_key(conn, false, root, mask | add, keycode, GrabMode::ASYNC, GrabMode::ASYNC)
            .map_err(|e| PlatformError::Os(format!("XGrabKey failed: {e}")))?
            .check()
            .map_err(|e| {
                PlatformError::Os(format!(
                    "could not grab chord (already in use by another client): {e}"
                ))
            })?;
    }
    Ok(())
}

fn ungrab_key_variants(conn: &RustConnection, root: Window, keycode: u8, mask: ModMask) {
    let extra = [ModMask::from(0u16), ModMask::LOCK, ModMask::M2, ModMask::LOCK | ModMask::M2];
    for add in extra {
        let _ = xproto::ungrab_key(conn, keycode, root, mask | add);
    }
    let _ = conn.flush();
}

/// X11 activation-chord listener using passive `XGrabKey`.
///
/// Key chords fire on the key press edge once the configured modifiers are
/// down; the grab consumes the event so the focused app never sees the chord
/// key. Physical modifier state is polled via `QueryKeymap` every ~25 ms and
/// published as `PhysicalModifiersChanged` for the modifier-leak guard.
/// `Esc` is grabbed (AnyModifier) while armed and consumed as `CancelKey`.
/// Hold mode emits `HoldEngaged`/`HoldReleased` on key down/up.
/// Modifier-only chords are rejected on X11 (use a key chord such as
/// `Ctrl+Alt+Space`; raw XI2 tracking is documented as future work).
pub struct X11ChordListener {
    running: Arc<AtomicBool>,
    armed: Arc<AtomicBool>,
    modifiers: Arc<AtomicU8>,
    handle: Option<JoinHandle<()>>,
}

impl X11ChordListener {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            armed: Arc::new(AtomicBool::new(false)),
            modifiers: Arc::new(AtomicU8::new(0)),
            handle: None,
        }
    }
}

impl Default for X11ChordListener {
    fn default() -> Self {
        Self::new()
    }
}

impl ChordListener for X11ChordListener {
    fn start(
        &mut self,
        config: ListenerConfig,
        tx: Sender<ChordAction>,
    ) -> Result<(), PlatformError> {
        if self.running.load(Ordering::SeqCst) {
            return Err(PlatformError::Os("hotkey listener is already running".into()));
        }
        if config.chord.is_modifier_only() {
            return Err(PlatformError::Unsupported(
                "modifier-only chords are not supported on X11; use a key chord such as Ctrl+Alt+Space"
                    .into(),
            ));
        }
        let uses_fn = config.chord.has_modifier(Modifier::Fn)
            || config.secondary.as_ref().map(|c| c.has_modifier(Modifier::Fn)).unwrap_or(false);
        if uses_fn {
            return Err(PlatformError::Unsupported(
                "Fn is not visible to X11; configure an OS-visible chord such as Ctrl+Alt+Space"
                    .into(),
            ));
        }
        let chord_key = config
            .chord
            .key()
            .and_then(keysym_for_key)
            .ok_or_else(|| PlatformError::Unsupported("unsupported chord key on X11".into()))?;
        let chord_mask = chord_mod_mask(&config.chord);
        let hold_mode = config.hold_mode;

        let running = self.running.clone();
        let armed = self.armed.clone();
        let modifiers = self.modifiers.clone();
        running.store(true, Ordering::SeqCst);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), PlatformError>>();

        let handle = std::thread::Builder::new()
            .name("heimdall-x11-hotkey".into())
            .spawn(move || {
                let (conn, screen_num) = match x11rb::connect(None) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = ready_tx.send(Err(PlatformError::Os(format!(
                            "failed to connect to the X server: {err}"
                        ))));
                        running.store(false, Ordering::SeqCst);
                        return;
                    }
                };
                let root = conn.setup().roots[screen_num].root;
                let chord_keycodes = keysym_keycodes(&conn, chord_key);
                let Some(&chord_keycode) = chord_keycodes.first() else {
                    let _ = ready_tx.send(Err(PlatformError::Os(
                        "chord key not present in the X keymap".into(),
                    )));
                    running.store(false, Ordering::SeqCst);
                    return;
                };
                if let Err(err) =
                    grab_key_with_lock_variants(&conn, root, chord_keycode, chord_mask)
                {
                    let _ = ready_tx.send(Err(err));
                    running.store(false, Ordering::SeqCst);
                    return;
                }

                let esc_keycode = keysym_keycodes(&conn, 0xFF1B).into_iter().next();
                let modifier_keys: Vec<(u8, Modifier)> = [
                    (0xFFE3, Modifier::Ctrl),
                    (0xFFE4, Modifier::Ctrl),
                    (0xFFE9, Modifier::Alt),
                    (0xFFEA, Modifier::Alt),
                    (0xFFE1, Modifier::Shift),
                    (0xFFE2, Modifier::Shift),
                    (0xFFEB, Modifier::Win),
                    (0xFFEC, Modifier::Win),
                ]
                .into_iter()
                .flat_map(|(sym, modifier)| {
                    keysym_keycodes(&conn, sym).into_iter().map(move |kc| (kc, modifier))
                })
                .collect();

                let _ = ready_tx.send(Ok(()));

                let mut key_down = false;
                let mut hold_active = false;
                let mut esc_grabbed = false;
                let mut last_mask = ModifierMask::empty();
                let mut last_poll = std::time::Instant::now();

                while running.load(Ordering::SeqCst) {
                    // Poll X events (grab deliveries).
                    loop {
                        match conn.poll_for_event() {
                            Ok(Some(event)) => match event {
                                x11rb::protocol::Event::KeyPress(ev) => {
                                    if Some(ev.detail) == esc_keycode
                                        && armed.load(Ordering::SeqCst)
                                    {
                                        let _ = tx.send(ChordAction::CancelKey);
                                        continue;
                                    }
                                    if ev.detail == chord_keycode {
                                        let has_mods = (ev.state.bits() & chord_mask.bits())
                                            == chord_mask.bits();
                                        if !has_mods {
                                            continue;
                                        }
                                        if key_down {
                                            // X11 auto-repeat sends press/release pairs; ignore repeats.
                                            continue;
                                        }
                                        key_down = true;
                                        if hold_mode {
                                            hold_active = true;
                                            let _ = tx.send(ChordAction::HoldEngaged);
                                        } else {
                                            let _ = tx.send(ChordAction::Toggle);
                                        }
                                    }
                                }
                                x11rb::protocol::Event::KeyRelease(ev) => {
                                    if ev.detail == chord_keycode {
                                        key_down = false;
                                        if hold_active {
                                            hold_active = false;
                                            let _ = tx.send(ChordAction::HoldReleased);
                                        }
                                    }
                                }
                                _ => {}
                            },
                            Ok(None) => break,
                            Err(_) => {
                                running.store(false, Ordering::SeqCst);
                                break;
                            }
                        }
                    }

                    // Esc grab mirrors the armed state.
                    let is_armed = armed.load(Ordering::SeqCst);
                    if let Some(esc) = esc_keycode {
                        if is_armed && !esc_grabbed {
                            if grab_key_with_lock_variants(&conn, root, esc, ModMask::from(0u16))
                                .is_ok()
                            {
                                esc_grabbed = true;
                            }
                        } else if !is_armed && esc_grabbed {
                            ungrab_key_variants(&conn, root, esc, ModMask::from(0u16));
                            esc_grabbed = false;
                        }
                    }

                    // Poll pressed modifiers for the leak guard and chord-release gate.
                    if last_poll.elapsed() >= Duration::from_millis(25) {
                        last_poll = std::time::Instant::now();
                        let keymap = match xproto::query_keymap(&conn) {
                            Ok(cookie) => cookie.reply().ok(),
                            Err(_) => None,
                        };
                        if let Some(reply) = keymap {
                            let mut mask = ModifierMask::empty();
                            for (kc, modifier) in &modifier_keys {
                                let pressed = reply
                                    .keys
                                    .get((*kc / 8) as usize)
                                    .map(|byte| byte & (1 << (*kc % 8)) != 0)
                                    .unwrap_or(false);
                                if pressed {
                                    mask.insert(*modifier);
                                }
                            }
                            if mask != last_mask {
                                last_mask = mask;
                                modifiers.store(mask.bits(), Ordering::Relaxed);
                                let _ = tx.send(ChordAction::PhysicalModifiersChanged(mask));
                            }
                        }
                    }

                    let _ = conn.flush();
                    std::thread::sleep(Duration::from_millis(8));
                }

                // Release grabs on exit.
                ungrab_key_variants(&conn, root, chord_keycode, chord_mask);
                if let Some(esc) = esc_keycode {
                    if esc_grabbed {
                        ungrab_key_variants(&conn, root, esc, ModMask::from(0u16));
                    }
                }
            })
            .map_err(|e| PlatformError::Os(format!("failed to spawn X11 hotkey thread: {e}")))?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => {
                self.handle = Some(handle);
                Ok(())
            }
            Ok(Err(err)) => Err(err),
            Err(_) => Err(PlatformError::Os("timed out waiting for X11 hotkey setup".into())),
        }
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    fn physical_modifiers(&self) -> ModifierMask {
        ModifierMask(self.modifiers.load(Ordering::Relaxed))
    }

    fn set_armed(&self, armed: bool) {
        self.armed.store(armed, Ordering::SeqCst);
    }
}

/// X11 pointer/click backend using the XTest extension.
pub struct X11PointerBackend {
    conn: RustConnection,
    root: Window,
    screen_w: i16,
    screen_h: i16,
    tap_hold_ms: u64,
}

impl X11PointerBackend {
    pub fn new() -> Result<Self, PlatformError> {
        let (conn, screen_num) = x11rb::connect(None)
            .map_err(|e| PlatformError::Os(format!("failed to connect to the X server: {e}")))?;
        let (root, screen_w, screen_h) = {
            let screen = &conn.setup().roots[screen_num];
            (
                screen.root,
                screen.width_in_pixels.min(i16::MAX as u16) as i16,
                screen.height_in_pixels.min(i16::MAX as u16) as i16,
            )
        };
        Ok(Self { conn, root, screen_w, screen_h, tap_hold_ms: 35 })
    }

    fn fake_input(
        &self,
        event_type: u8,
        detail: u8,
        root_x: i16,
        root_y: i16,
    ) -> Result<(), PlatformError> {
        self.conn
            .xtest_fake_input(
                event_type,
                detail,
                0,
                self.root,
                root_x.clamp(0, self.screen_w.saturating_sub(1)),
                root_y.clamp(0, self.screen_h.saturating_sub(1)),
                0,
            )
            .map_err(|e| PlatformError::Os(format!("XTestFakeInput failed: {e}")))?;
        Ok(())
    }
}

impl PointerBackend for X11PointerBackend {
    fn move_pointer(&mut self, x: f32, y: f32) -> Result<(), PlatformError> {
        let rx = x.round().clamp(0.0, i16::MAX as f32) as i16;
        let ry = y.round().clamp(0.0, i16::MAX as f32) as i16;
        self.fake_input(EVENT_MOTION_NOTIFY, 0, rx, ry)?;
        let _ = self.conn.flush();
        Ok(())
    }

    fn click(&mut self, button: ClickButton) -> Result<(), PlatformError> {
        let detail = match button {
            ClickButton::Left => 1u8,
            ClickButton::Right => 3u8,
        };
        // Keep the button press at the current cursor position.
        let pos = self.cursor_pos().unwrap_or_else(|| Point::new(0.0, 0.0));
        let rx = pos.x.round().clamp(0.0, i16::MAX as f32) as i16;
        let ry = pos.y.round().clamp(0.0, i16::MAX as f32) as i16;
        self.fake_input(EVENT_BUTTON_PRESS, detail, rx, ry)?;
        let _ = self.conn.flush();
        std::thread::sleep(Duration::from_millis(self.tap_hold_ms));
        self.fake_input(EVENT_BUTTON_RELEASE, detail, rx, ry)?;
        let _ = self.conn.flush();
        Ok(())
    }

    fn cursor_pos(&self) -> Option<Point> {
        let reply = xproto::query_pointer(&self.conn, self.root).ok()?.reply().ok()?;
        Some(Point::new(reply.root_x as f32, reply.root_y as f32))
    }

    fn name(&self) -> &str {
        "linux-x11-xtest"
    }
}

/// X11 display enumeration via RandR monitors (falls back to the screen size).
pub struct X11DisplayProvider;

impl X11DisplayProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for X11DisplayProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl DisplayProvider for X11DisplayProvider {
    fn displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        let (conn, screen_num) = x11rb::connect(None)
            .map_err(|e| PlatformError::Os(format!("failed to connect to the X server: {e}")))?;
        let screen = &conn.setup().roots[screen_num];
        let root = screen.root;
        let mut out = Vec::new();
        let monitors = match conn.randr_get_monitors(root, true) {
            Ok(cookie) => cookie.reply().ok(),
            Err(_) => None,
        };
        if let Some(reply) = monitors {
            for (idx, monitor) in reply.monitors.iter().enumerate() {
                let id = idx as u32;
                out.push(DisplayInfo {
                    id,
                    name: format!("X11-monitor-{idx}"),
                    rect: DisplayRect {
                        id,
                        x: monitor.x as f32,
                        y: monitor.y as f32,
                        w: monitor.width.max(1) as f32,
                        h: monitor.height.max(1) as f32,
                    },
                    scale: 1.0,
                });
            }
        }
        if out.is_empty() {
            out.push(DisplayInfo {
                id: 0,
                name: "X11-root".into(),
                rect: DisplayRect {
                    id: 0,
                    x: 0.0,
                    y: 0.0,
                    w: screen.width_in_pixels.max(1) as f32,
                    h: screen.height_in_pixels.max(1) as f32,
                },
                scale: 1.0,
            });
        }
        Ok(out)
    }
}

/// X11 foreground monitor polling the input focus window.
pub struct X11ForegroundMonitor {
    conn: RustConnection,
    last_focus: Window,
}

impl X11ForegroundMonitor {
    pub fn try_new() -> Result<Self, PlatformError> {
        let (conn, _) = x11rb::connect(None)
            .map_err(|e| PlatformError::Os(format!("failed to connect to the X server: {e}")))?;
        let last_focus = match xproto::get_input_focus(&conn) {
            Ok(cookie) => cookie.reply().map(|r| r.focus).unwrap_or(0),
            Err(_) => 0,
        };
        Ok(Self { conn, last_focus })
    }
}

impl ForegroundMonitor for X11ForegroundMonitor {
    fn poll_foreground_changed(&mut self) -> bool {
        let focus = match xproto::get_input_focus(&self.conn) {
            Ok(cookie) => match cookie.reply() {
                Ok(reply) => reply.focus,
                Err(_) => return false,
            },
            Err(_) => return false,
        };
        if focus != self.last_focus {
            self.last_focus = focus;
            return focus != 0;
        }
        false
    }
}
