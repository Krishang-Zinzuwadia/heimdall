//! macOS platform adapters (Phase 4): `CGEventTap` chord capture,
//! `CGEvent` pointer/click injection with cleared modifier flags, TCC
//! permission preflight (Accessibility + Input Monitoring), and CoreGraphics
//! display enumeration.
//!
//! The adapter talks directly to ApplicationServices / CoreGraphics /
//! CoreFoundation through raw FFI so the crate stays dependency-free. It is
//! compile-checked on the `x86_64-apple-darwin` target; hardware validation
//! requires a macOS host (tracked in the Phase 5 manual HIL checklist).

use crate::{
    ChordListener, DisplayInfo, DisplayProvider, ForegroundMonitor, ListenerConfig, PlatformError,
    PointerBackend,
};
use heimdall_core::chord::{Chord, Modifier, ModifierMask, NamedKey};
use heimdall_core::chord_detector::{
    ChordAction, ChordDetector, ChordDetectorConfig, KeyInput, PhysicalKey,
};
use heimdall_core::intent::ClickButton;
use heimdall_core::tracker::{DisplayRect, Point};
use std::ffi::c_void;
use std::os::raw::{c_double, c_int};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

type CGEventRef = *mut c_void;
type CFMachPortRef = *mut c_void;
type CFRunLoopRef = *mut c_void;
type CFRunLoopSourceRef = *mut c_void;
type CFStringRef = *const c_void;
type CFAllocatorRef = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGPoint {
    x: c_double,
    y: c_double,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGSize {
    width: c_double,
    height: c_double,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

// CGEventType
const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
const LEFT_MOUSE_DOWN: u32 = 1;
const LEFT_MOUSE_UP: u32 = 2;
const RIGHT_MOUSE_DOWN: u32 = 3;
const RIGHT_MOUSE_UP: u32 = 4;
const MOUSE_MOVED: u32 = 5;
const TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

// CGEventFlags
const FLAG_SHIFT: u64 = 0x0002_0000;
const FLAG_CONTROL: u64 = 0x0004_0000;
const FLAG_ALT: u64 = 0x0008_0000;
const FLAG_COMMAND: u64 = 0x0010_0000;
const FLAG_FN: u64 = 0x0080_0000;

// CGEventField
const FIELD_KEYCODE: u32 = 9;
const FIELD_AUTOREPEAT: u32 = 8;

// CGEventTapLocation / placement / options
const TAP_SESSION: u32 = 1;
const TAP_HID: u32 = 0;
const PLACE_HEAD: u32 = 0;
const OPTION_DEFAULT: u32 = 0;

const HOTKEY_EVENT_MASK: u64 = (1 << KEY_DOWN) | (1 << KEY_UP) | (1 << FLAGS_CHANGED);

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventCreateMouseEvent(
        source: *mut c_void,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    fn CGEventCreate(source: *mut c_void) -> CGEventRef;
    fn CGEventPost(tap: u32, event: CGEventRef);
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: extern "C" fn(CFMachPortRef, u32, CGEventRef, *mut c_void) -> CGEventRef,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut u32,
        display_count: *mut u32,
    ) -> c_int;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGMainDisplayID() -> u32;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFMachPortCreateRunLoopSource(
        allocator: CFAllocatorRef,
        port: CFMachPortRef,
        order: isize,
    ) -> CFRunLoopSourceRef;
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    fn CFRunLoopRun();
    fn CFRunLoopStop(rl: CFRunLoopRef);
    fn CFRelease(cf: *const c_void);
    static kCFRunLoopCommonModes: CFStringRef;
}

/// Whether the process is trusted for Accessibility (event posting / tap).
pub fn accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Whether the process may listen to keyboard events (Input Monitoring).
pub fn listen_event_access() -> bool {
    unsafe { CGPreflightListenEventAccess() }
}

/// Prompts for Input Monitoring access (shows the system dialog once).
pub fn request_listen_event_access() -> bool {
    unsafe { CGRequestListenEventAccess() }
}

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn mac_vk_char(vk: u16) -> Option<char> {
    const MAP: [(u16, char); 47] = [
        (0, 'A'),
        (1, 'S'),
        (2, 'D'),
        (3, 'F'),
        (4, 'H'),
        (5, 'G'),
        (6, 'Z'),
        (7, 'X'),
        (8, 'C'),
        (9, 'V'),
        (11, 'B'),
        (12, 'Q'),
        (13, 'W'),
        (14, 'E'),
        (15, 'R'),
        (16, 'Y'),
        (17, 'T'),
        (18, '1'),
        (19, '2'),
        (20, '3'),
        (21, '4'),
        (22, '6'),
        (23, '5'),
        (24, '='),
        (25, '9'),
        (26, '7'),
        (27, '-'),
        (28, '8'),
        (29, '0'),
        (30, ']'),
        (31, 'O'),
        (32, 'U'),
        (33, '['),
        (34, 'I'),
        (35, 'P'),
        (37, 'L'),
        (38, 'J'),
        (39, '\''),
        (40, 'K'),
        (41, ';'),
        (42, '\\'),
        (43, ','),
        (44, '/'),
        (45, 'N'),
        (46, 'M'),
        (47, '.'),
        (50, '`'),
    ];
    MAP.iter().find(|(code, _)| *code == vk).map(|(_, ch)| *ch)
}

fn modifier_for_vk(vk: u16) -> Option<(Modifier, u64)> {
    match vk {
        0x3B | 0x3E => Some((Modifier::Ctrl, FLAG_CONTROL)),
        0x3A | 0x3D => Some((Modifier::Alt, FLAG_ALT)),
        0x38 | 0x3C => Some((Modifier::Shift, FLAG_SHIFT)),
        0x37 | 0x36 => Some((Modifier::Win, FLAG_COMMAND)),
        0x3F => Some((Modifier::Fn, FLAG_FN)),
        _ => None,
    }
}

fn mac_physical_key(vk: u16) -> PhysicalKey {
    if let Some((modifier, _)) = modifier_for_vk(vk) {
        return PhysicalKey::Modifier(modifier);
    }
    match vk {
        0x35 => PhysicalKey::Named(NamedKey::Escape),
        0x31 => PhysicalKey::Named(NamedKey::Space),
        0x30 => PhysicalKey::Named(NamedKey::Tab),
        0x24 => PhysicalKey::Named(NamedKey::Enter),
        0x33 => PhysicalKey::Named(NamedKey::Backspace),
        0x75 => PhysicalKey::Named(NamedKey::Delete),
        0x73 => PhysicalKey::Named(NamedKey::Home),
        0x77 => PhysicalKey::Named(NamedKey::End),
        0x74 => PhysicalKey::Named(NamedKey::PageUp),
        0x79 => PhysicalKey::Named(NamedKey::PageDown),
        0x7E => PhysicalKey::Named(NamedKey::Up),
        0x7D => PhysicalKey::Named(NamedKey::Down),
        0x7B => PhysicalKey::Named(NamedKey::Left),
        0x7C => PhysicalKey::Named(NamedKey::Right),
        0x7A => PhysicalKey::Named(NamedKey::Function(1)),
        0x78 => PhysicalKey::Named(NamedKey::Function(2)),
        0x63 => PhysicalKey::Named(NamedKey::Function(3)),
        0x76 => PhysicalKey::Named(NamedKey::Function(4)),
        0x60 => PhysicalKey::Named(NamedKey::Function(5)),
        0x61 => PhysicalKey::Named(NamedKey::Function(6)),
        0x62 => PhysicalKey::Named(NamedKey::Function(7)),
        0x64 => PhysicalKey::Named(NamedKey::Function(8)),
        0x65 => PhysicalKey::Named(NamedKey::Function(9)),
        0x6D => PhysicalKey::Named(NamedKey::Function(10)),
        0x67 => PhysicalKey::Named(NamedKey::Function(11)),
        0x6F => PhysicalKey::Named(NamedKey::Function(12)),
        other => mac_vk_char(other).map(PhysicalKey::Char).unwrap_or(PhysicalKey::Other(other)),
    }
}

struct MacGlobal {
    detector: Mutex<ChordDetector>,
    tx: Mutex<Option<Sender<ChordAction>>>,
    modifiers: AtomicU8,
    tap: AtomicU64,
    runloop: AtomicU64,
}

static GLOBAL: OnceLock<MacGlobal> = OnceLock::new();

fn global() -> &'static MacGlobal {
    GLOBAL.get_or_init(|| MacGlobal {
        detector: Mutex::new(ChordDetector::new(ChordDetectorConfig::new(
            Chord::platform_default(),
            None,
            false,
        ))),
        tx: Mutex::new(None),
        modifiers: AtomicU8::new(0),
        tap: AtomicU64::new(0),
        runloop: AtomicU64::new(0),
    })
}

extern "C" fn tap_callback(
    _proxy: CFMachPortRef,
    event_type: u32,
    event: CGEventRef,
    _user_info: *mut c_void,
) -> CGEventRef {
    if event_type == TAP_DISABLED_BY_TIMEOUT || event_type == TAP_DISABLED_BY_USER_INPUT {
        if let Some(global) = GLOBAL.get() {
            let tap = global.tap.load(Ordering::SeqCst) as CFMachPortRef;
            if !tap.is_null() {
                unsafe { CGEventTapEnable(tap, true) };
            }
        }
        return event;
    }
    let Some(global) = GLOBAL.get() else {
        return event;
    };
    if event.is_null() {
        return event;
    }
    let (vk, flags, repeat) = unsafe {
        (
            CGEventGetIntegerValueField(event, FIELD_KEYCODE) as u16,
            CGEventGetFlags(event),
            CGEventGetIntegerValueField(event, FIELD_AUTOREPEAT) != 0,
        )
    };

    let mut mask = ModifierMask::empty();
    if flags & FLAG_CONTROL != 0 {
        mask.insert(Modifier::Ctrl);
    }
    if flags & FLAG_ALT != 0 {
        mask.insert(Modifier::Alt);
    }
    if flags & FLAG_SHIFT != 0 {
        mask.insert(Modifier::Shift);
    }
    if flags & FLAG_COMMAND != 0 {
        mask.insert(Modifier::Win);
    }
    if flags & FLAG_FN != 0 {
        mask.insert(Modifier::Fn);
    }
    global.modifiers.store(mask.bits(), Ordering::Relaxed);

    let (down, is_repeat) = match event_type {
        KEY_DOWN => (true, repeat),
        KEY_UP => (false, false),
        FLAGS_CHANGED => {
            let Some((_, bit)) = modifier_for_vk(vk) else {
                return event;
            };
            (flags & bit != 0, false)
        }
        _ => return event,
    };

    let input = KeyInput { ts_ms: now_ms(), key: mac_physical_key(vk), down, repeat: is_repeat };
    let decision = match global.detector.lock() {
        Ok(mut detector) => detector.on_key(input),
        Err(_) => return event,
    };
    if !decision.actions.is_empty() {
        if let Ok(tx_lock) = global.tx.lock() {
            if let Some(tx) = tx_lock.as_ref() {
                for action in &decision.actions {
                    let _ = tx.send(*action);
                }
            }
        }
    }
    if decision.consume {
        return std::ptr::null_mut();
    }
    event
}

/// macOS chord listener backed by a session-level `CGEventTap`.
pub struct MacChordListener {
    handle: Option<JoinHandle<()>>,
    running: Arc<std::sync::atomic::AtomicBool>,
}

impl MacChordListener {
    pub fn new() -> Self {
        Self { handle: None, running: Arc::new(std::sync::atomic::AtomicBool::new(false)) }
    }
}

impl Default for MacChordListener {
    fn default() -> Self {
        Self::new()
    }
}

impl ChordListener for MacChordListener {
    fn start(
        &mut self,
        config: ListenerConfig,
        tx: Sender<ChordAction>,
    ) -> Result<(), PlatformError> {
        if !listen_event_access() {
            let _ = request_listen_event_access();
            if !listen_event_access() {
                return Err(PlatformError::PermissionDenied(
                    "Input Monitoring permission is required (System Settings > Privacy & Security > Input Monitoring)"
                        .into(),
                ));
            }
        }
        if !accessibility_trusted() {
            return Err(PlatformError::PermissionDenied(
                "Accessibility permission is required (System Settings > Privacy & Security > Accessibility)"
                    .into(),
            ));
        }
        let global = global();
        {
            let mut detector = global
                .detector
                .lock()
                .map_err(|_| PlatformError::Os("chord detector lock poisoned".into()))?;
            *detector = ChordDetector::new(ChordDetectorConfig {
                chord: config.chord.clone(),
                secondary: config.secondary.clone(),
                hold_mode: config.hold_mode,
                chord_window_ms: config.chord_window_ms,
                release_window_ms: config.release_window_ms,
                toggle_debounce_ms: config.toggle_debounce_ms,
                consume_win_release: config.consume_win_release,
            });
        }
        if let Ok(mut lock) = global.tx.lock() {
            *lock = Some(tx);
        }

        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), PlatformError>>();
        let running = self.running.clone();
        let running_thread = running.clone();
        running.store(true, Ordering::SeqCst);
        let handle = std::thread::Builder::new()
            .name("heimdall-macos-hotkey".into())
            .spawn(move || unsafe {
                let tap = CGEventTapCreate(
                    TAP_SESSION,
                    PLACE_HEAD,
                    OPTION_DEFAULT,
                    HOTKEY_EVENT_MASK,
                    tap_callback,
                    std::ptr::null_mut(),
                );
                if tap.is_null() {
                    let _ = ready_tx.send(Err(PlatformError::Os(
                        "CGEventTapCreate failed (permission missing or secure input active)"
                            .into(),
                    )));
                    running_thread.store(false, Ordering::SeqCst);
                    return;
                }
                global.tap.store(tap as usize as u64, Ordering::SeqCst);
                CGEventTapEnable(tap, true);
                let source = CFMachPortCreateRunLoopSource(std::ptr::null_mut(), tap, 0);
                let runloop = CFRunLoopGetCurrent();
                global.runloop.store(runloop as usize as u64, Ordering::SeqCst);
                if !source.is_null() {
                    CFRunLoopAddSource(runloop, source, kCFRunLoopCommonModes);
                    CFRelease(source as *const c_void);
                }
                let _ = ready_tx.send(Ok(()));
                CFRunLoopRun();
                global.tap.store(0, Ordering::SeqCst);
                global.runloop.store(0, Ordering::SeqCst);
                running_thread.store(false, Ordering::SeqCst);
            })
            .map_err(|e| {
                running.store(false, Ordering::SeqCst);
                PlatformError::Os(format!("failed to spawn macOS hotkey thread: {e}"))
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => {
                self.handle = Some(handle);
                Ok(())
            }
            Ok(Err(err)) => Err(err),
            Err(_) => Err(PlatformError::Os("timed out waiting for the macOS event tap".into())),
        }
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(global) = GLOBAL.get() {
            let tap = global.tap.load(Ordering::SeqCst) as CFMachPortRef;
            if !tap.is_null() {
                unsafe { CGEventTapEnable(tap, false) };
            }
            let runloop = global.runloop.load(Ordering::SeqCst) as CFRunLoopRef;
            if !runloop.is_null() {
                unsafe { CFRunLoopStop(runloop) };
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    fn physical_modifiers(&self) -> ModifierMask {
        GLOBAL
            .get()
            .map(|g| ModifierMask(g.modifiers.load(Ordering::Relaxed)))
            .unwrap_or(ModifierMask::empty())
    }

    fn set_armed(&self, armed: bool) {
        if let Some(global) = GLOBAL.get() {
            if let Ok(mut detector) = global.detector.lock() {
                detector.set_armed(armed);
            }
        }
    }
}

/// macOS pointer/click backend posting CGEvents with modifier flags cleared
/// (so physically held chord modifiers never leak into injected clicks).
pub struct MacPointerBackend {
    tap_hold_ms: u64,
}

impl MacPointerBackend {
    pub fn new() -> Result<Self, PlatformError> {
        if !accessibility_trusted() {
            return Err(PlatformError::PermissionDenied(
                "Accessibility permission is required for pointer/click injection".into(),
            ));
        }
        Ok(Self { tap_hold_ms: 35 })
    }

    fn post_mouse(mouse_type: u32, point: CGPoint, button: u32) -> Result<(), PlatformError> {
        unsafe {
            let event = CGEventCreateMouseEvent(std::ptr::null_mut(), mouse_type, point, button);
            if event.is_null() {
                return Err(PlatformError::Os("CGEventCreateMouseEvent failed".into()));
            }
            CGEventSetFlags(event, 0);
            CGEventPost(TAP_HID, event);
            CFRelease(event as *const c_void);
        }
        Ok(())
    }
}

impl PointerBackend for MacPointerBackend {
    fn move_pointer(&mut self, x: f32, y: f32) -> Result<(), PlatformError> {
        Self::post_mouse(MOUSE_MOVED, CGPoint { x: x as f64, y: y as f64 }, 0)
    }

    fn click(&mut self, button: ClickButton) -> Result<(), PlatformError> {
        let pos = self.cursor_pos().unwrap_or_else(|| Point::new(0.0, 0.0));
        let point = CGPoint { x: pos.x as f64, y: pos.y as f64 };
        let (down_type, up_type, mouse_button) = match button {
            ClickButton::Left => (LEFT_MOUSE_DOWN, LEFT_MOUSE_UP, 0u32),
            ClickButton::Right => (RIGHT_MOUSE_DOWN, RIGHT_MOUSE_UP, 1u32),
        };
        Self::post_mouse(down_type, point, mouse_button)?;
        std::thread::sleep(Duration::from_millis(self.tap_hold_ms));
        Self::post_mouse(up_type, point, mouse_button)
    }

    fn cursor_pos(&self) -> Option<Point> {
        unsafe {
            let event = CGEventCreate(std::ptr::null_mut());
            if event.is_null() {
                return None;
            }
            let location = CGEventGetLocation(event);
            CFRelease(event as *const c_void);
            Some(Point::new(location.x as f32, location.y as f32))
        }
    }

    fn name(&self) -> &str {
        "macos-cgevent"
    }
}

/// macOS display enumeration via `CGGetActiveDisplayList` / `CGDisplayBounds`.
pub struct MacDisplayProvider;

impl MacDisplayProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MacDisplayProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl DisplayProvider for MacDisplayProvider {
    fn displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        unsafe {
            let main = CGMainDisplayID();
            let mut count: u32 = 0;
            if CGGetActiveDisplayList(0, std::ptr::null_mut(), &mut count) != 0 || count == 0 {
                return Err(PlatformError::Os("CGGetActiveDisplayList failed".into()));
            }
            let mut ids = vec![0u32; count as usize];
            let mut got: u32 = 0;
            if CGGetActiveDisplayList(count, ids.as_mut_ptr(), &mut got) != 0 {
                return Err(PlatformError::Os("CGGetActiveDisplayList failed".into()));
            }
            let mut out = Vec::new();
            for (idx, display) in ids.into_iter().enumerate().take(got as usize) {
                let bounds = CGDisplayBounds(display);
                let id = if display == main { 0 } else { idx as u32 + 1 };
                out.push(DisplayInfo {
                    id,
                    name: format!("macOS-display-{id}"),
                    rect: DisplayRect {
                        id,
                        x: bounds.origin.x as f32,
                        y: bounds.origin.y as f32,
                        w: bounds.size.width.max(1.0) as f32,
                        h: bounds.size.height.max(1.0) as f32,
                    },
                    scale: 1.0,
                });
            }
            Ok(out)
        }
    }
}

// Platform lib expects this symbol in its cfg(macos) fallback (foreground
// monitoring on macOS uses the null monitor for now).
#[allow(dead_code)]
pub fn _foreground_placeholder<T: ForegroundMonitor>(monitor: T) -> T {
    monitor
}
