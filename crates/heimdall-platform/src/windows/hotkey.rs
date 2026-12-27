//! Windows global chord listener using a low-level keyboard hook
//! (`WH_KEYBOARD_LL`) plus the pure [`ChordDetector`] state machine.
//!
//! The hook runs on a dedicated thread with its own message loop. Callbacks
//! never block: they update the detector, copy decisions out, and return
//! `LRESULT(1)` to consume handled keys.

use crate::{ChordListener, ListenerConfig, PlatformError};
use heimdall_core::chord::{Chord, Modifier, ModifierMask, NamedKey};
use heimdall_core::chord_detector::{
    ChordAction, ChordDetector, ChordDetectorConfig, KeyDecision, KeyInput, PhysicalKey,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, MAP_VIRTUAL_KEY_TYPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

struct DetectorState {
    detector: ChordDetector,
    pressed_vks: HashSet<u32>,
}

struct GlobalState {
    detector: Mutex<DetectorState>,
    tx: Mutex<Option<Sender<ChordAction>>>,
    modifiers: AtomicU8,
    running: AtomicBool,
    thread_id: AtomicU32,
    /// Last message-loop / hook-callback heartbeat in monotonic milliseconds.
    heartbeat_ms: AtomicU64,
}

static GLOBAL: OnceLock<GlobalState> = OnceLock::new();

fn global() -> &'static GlobalState {
    GLOBAL.get_or_init(|| GlobalState {
        detector: Mutex::new(DetectorState {
            detector: ChordDetector::new(ChordDetectorConfig::new(
                Chord::platform_default(),
                None,
                false,
            )),
            pressed_vks: HashSet::new(),
        }),
        tx: Mutex::new(None),
        modifiers: AtomicU8::new(0),
        running: AtomicBool::new(false),
        thread_id: AtomicU32::new(0),
        heartbeat_ms: AtomicU64::new(0),
    })
}

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Age of the hotkey thread heartbeat in milliseconds (for watchdogs).
pub fn heartbeat_age_ms() -> Option<u64> {
    GLOBAL.get().map(|g| {
        let beat = g.heartbeat_ms.load(Ordering::Relaxed);
        if beat == 0 {
            u64::MAX
        } else {
            now_ms().saturating_sub(beat)
        }
    })
}

fn vk_to_physical(vk: u32) -> PhysicalKey {
    match vk {
        0xA2 | 0xA3 | 0x11 => PhysicalKey::Modifier(Modifier::Ctrl), // L/R CONTROL, CONTROL
        0xA4 | 0xA5 | 0x12 => PhysicalKey::Modifier(Modifier::Alt),  // L/R MENU, MENU
        0xA0 | 0xA1 | 0x10 => PhysicalKey::Modifier(Modifier::Shift), // L/R SHIFT, SHIFT
        0x5B | 0x5C => PhysicalKey::Modifier(Modifier::Win),         // L/R WIN
        0x1B => PhysicalKey::Named(NamedKey::Escape),
        0x20 => PhysicalKey::Named(NamedKey::Space),
        0x09 => PhysicalKey::Named(NamedKey::Tab),
        0x0D => PhysicalKey::Named(NamedKey::Enter),
        0x08 => PhysicalKey::Named(NamedKey::Backspace),
        0x2E => PhysicalKey::Named(NamedKey::Delete),
        0x24 => PhysicalKey::Named(NamedKey::Home),
        0x23 => PhysicalKey::Named(NamedKey::End),
        0x21 => PhysicalKey::Named(NamedKey::PageUp),
        0x22 => PhysicalKey::Named(NamedKey::PageDown),
        0x26 => PhysicalKey::Named(NamedKey::Up),
        0x28 => PhysicalKey::Named(NamedKey::Down),
        0x25 => PhysicalKey::Named(NamedKey::Left),
        0x27 => PhysicalKey::Named(NamedKey::Right),
        0x70..=0x87 => PhysicalKey::Named(NamedKey::Function((vk - 0x70 + 1) as u8)),
        0x30..=0x39 => PhysicalKey::Char(char::from_digit(vk - 0x30, 10).unwrap_or('0')),
        0x41..=0x5A => PhysicalKey::Char((vk as u8) as char),
        other => {
            // Ask Windows for the character produced by this VK.
            let mapped = unsafe {
                MapVirtualKeyW(other, MAP_VIRTUAL_KEY_TYPE(2 /* MAPVK_VK_TO_CHAR */))
            };
            let ch = char::from_u32(mapped & 0xFFFF);
            match ch {
                Some(c) if c.is_ascii_alphanumeric() => PhysicalKey::Char(c.to_ascii_uppercase()),
                Some(c)
                    if matches!(
                        c,
                        '`' | '-' | '=' | '[' | ']' | '\\' | ';' | '\'' | ',' | '.' | '/'
                    ) =>
                {
                    PhysicalKey::Char(c)
                }
                _ => PhysicalKey::Other(other as u16),
            }
        }
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if (down || up) && lparam.0 != 0 {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            if !kb.flags.contains(LLKHF_INJECTED) {
                if let Some(global) = GLOBAL.get() {
                    global.heartbeat_ms.store(now_ms(), Ordering::Relaxed);
                    let vk = kb.vkCode;
                    let physical = vk_to_physical(vk);
                    let decision = {
                        match global.detector.lock() {
                            Ok(mut guard) => {
                                let repeat = if down {
                                    !guard.pressed_vks.insert(vk)
                                } else {
                                    guard.pressed_vks.remove(&vk);
                                    false
                                };
                                let input =
                                    KeyInput { ts_ms: now_ms(), key: physical, down, repeat };
                                let decision = guard.detector.on_key(input);
                                global.modifiers.store(
                                    guard.detector.physical_modifiers().bits(),
                                    Ordering::Relaxed,
                                );
                                decision
                            }
                            Err(_) => KeyDecision::default(),
                        }
                    };
                    if !decision.actions.is_empty() {
                        if let Ok(lock) = global.tx.lock() {
                            if let Some(tx) = lock.as_ref() {
                                for action in &decision.actions {
                                    let _ = tx.send(*action);
                                }
                            }
                        }
                    }
                    if decision.consume {
                        return LRESULT(1);
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// Windows low-level keyboard hook wrapped as a [`ChordListener`].
pub struct WindowsChordListener {
    thread_id: Option<u32>,
    running: bool,
}

impl WindowsChordListener {
    pub fn new() -> Self {
        Self { thread_id: None, running: false }
    }
}

impl Default for WindowsChordListener {
    fn default() -> Self {
        Self::new()
    }
}

impl ChordListener for WindowsChordListener {
    fn start(
        &mut self,
        config: ListenerConfig,
        tx: Sender<ChordAction>,
    ) -> Result<(), PlatformError> {
        let global = global();
        if global.running.swap(true, Ordering::SeqCst) {
            return Err(PlatformError::Os("hotkey listener is already running".into()));
        }
        {
            let mut guard = global
                .detector
                .lock()
                .map_err(|_| PlatformError::Os("hotkey detector lock poisoned".into()))?;
            guard.detector = ChordDetector::new(ChordDetectorConfig {
                chord: config.chord.clone(),
                secondary: config.secondary.clone(),
                hold_mode: config.hold_mode,
                chord_window_ms: config.chord_window_ms,
                release_window_ms: config.release_window_ms,
                toggle_debounce_ms: config.toggle_debounce_ms,
                consume_win_release: config.consume_win_release,
            });
            guard.pressed_vks.clear();
        }
        if let Ok(mut lock) = global.tx.lock() {
            *lock = Some(tx);
        }

        let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, PlatformError>>();
        std::thread::Builder::new()
            .name("heimdall-hotkey".into())
            .spawn(move || unsafe {
                let hook = match SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(keyboard_proc),
                    HINSTANCE::default(),
                    0,
                ) {
                    Ok(hook) => hook,
                    Err(err) => {
                        let _ = ready_tx.send(Err(PlatformError::Os(format!(
                            "failed to install keyboard hook: {err}"
                        ))));
                        global.running.store(false, Ordering::SeqCst);
                        return;
                    }
                };
                let tid = GetCurrentThreadId();
                global.thread_id.store(tid, Ordering::SeqCst);
                let _ = ready_tx.send(Ok(tid));
                // Periodic thread timer keeps the heartbeat fresh while idle.
                let _timer = SetTimer(None, 0, 250, None);
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    global.heartbeat_ms.store(now_ms(), Ordering::Relaxed);
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(hook);
                global.thread_id.store(0, Ordering::SeqCst);
                global.running.store(false, Ordering::SeqCst);
            })
            .map_err(|e| {
                global.running.store(false, Ordering::SeqCst);
                PlatformError::Os(format!("failed to spawn hotkey thread: {e}"))
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(tid)) => {
                self.thread_id = Some(tid);
                self.running = true;
                Ok(())
            }
            Ok(Err(err)) => Err(err),
            Err(_) => {
                global.running.store(false, Ordering::SeqCst);
                Err(PlatformError::Os("timed out waiting for keyboard hook".into()))
            }
        }
    }

    fn stop(&mut self) {
        if let Some(tid) = self.thread_id.take() {
            if let Some(global) = GLOBAL.get() {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
                global.running.store(false, Ordering::SeqCst);
            }
        }
        self.running = false;
    }

    fn physical_modifiers(&self) -> ModifierMask {
        GLOBAL
            .get()
            .map(|g| ModifierMask(g.modifiers.load(Ordering::Relaxed)))
            .unwrap_or(ModifierMask::empty())
    }

    fn set_armed(&self, armed: bool) {
        if let Some(global) = GLOBAL.get() {
            if let Ok(mut guard) = global.detector.lock() {
                guard.detector.set_armed(armed);
            }
        }
    }
}
