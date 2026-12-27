//! Platform adapters for Heimdall: global hotkeys, pointer/click injection,
//! display enumeration, foreground monitoring, and keystore helpers.
//!
//! Windows implementations live in [`windows`] (Phase 2). macOS and Linux
//! adapters are added in Phase 4 behind the same traits.

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod mock;
#[cfg(target_os = "windows")]
pub mod windows;

use heimdall_core::chord::{Chord, ModifierMask};
use heimdall_core::chord_detector::ChordAction;
use heimdall_core::intent::ClickButton;
use heimdall_core::tracker::{DisplayRect, Point};
use serde::{Deserialize, Serialize};
use std::sync::mpsc::Sender;
use thiserror::Error;

/// Errors returned by platform adapters.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PlatformError {
    #[error("unsupported on this platform: {0}")]
    Unsupported(String),
    #[error("platform error: {0}")]
    Os(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
}

/// Configuration handed to a [`ChordListener`].
#[derive(Debug, Clone, PartialEq)]
pub struct ListenerConfig {
    pub chord: Chord,
    pub secondary: Option<Chord>,
    pub hold_mode: bool,
    pub chord_window_ms: u64,
    pub release_window_ms: u64,
    pub toggle_debounce_ms: u64,
    pub consume_win_release: bool,
}

impl ListenerConfig {
    pub fn new(chord: Chord, secondary: Option<Chord>, hold_mode: bool) -> Self {
        Self {
            chord,
            secondary,
            hold_mode,
            chord_window_ms: 80,
            release_window_ms: 150,
            toggle_debounce_ms: 250,
            consume_win_release: true,
        }
    }
}

/// Global activation-chord listener. Actions are delivered on the channel
/// passed to [`ChordListener::start`]; `physical_modifiers` is an atomic
/// snapshot consumed by the modifier-leak guard.
pub trait ChordListener: Send {
    fn start(
        &mut self,
        config: ListenerConfig,
        tx: Sender<ChordAction>,
    ) -> Result<(), PlatformError>;
    fn stop(&mut self);
    fn physical_modifiers(&self) -> ModifierMask;
    /// Informs the listener whether `Esc` should be consumed as a cancel key.
    fn set_armed(&self, armed: bool);
}

/// Pointer movement and click injection backend.
pub trait PointerBackend: Send {
    fn move_pointer(&mut self, x: f32, y: f32) -> Result<(), PlatformError>;
    /// Issues an atomic button tap (down then up) at the current cursor position.
    fn click(&mut self, button: ClickButton) -> Result<(), PlatformError>;
    fn cursor_pos(&self) -> Option<Point>;
    fn name(&self) -> &str;
}

/// One display in the virtual desktop (logical/physical coordinates of the
/// active OS coordinate space; DPI-aware on Windows means physical pixels).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
    pub rect: DisplayRect,
    pub scale: f32,
}

/// Display enumeration.
pub trait DisplayProvider: Send {
    fn displays(&self) -> Result<Vec<DisplayInfo>, PlatformError>;
}

/// Foreground-window change detector.
pub trait ForegroundMonitor: Send {
    /// Returns `true` once when the foreground window changed since the last poll.
    fn poll_foreground_changed(&mut self) -> bool;
}

/// True when running inside a Wayland session (no native global grabs/injection).
pub fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE")
            .map(|v| v.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
}

/// Creates the platform default chord listener (Windows hook, Linux X11 grab,
/// macOS event tap; no-op on Wayland/unknown platforms). On Wayland use a
/// compositor shortcut calling `heimdall toggle` instead.
pub fn default_chord_listener() -> Box<dyn ChordListener> {
    #[cfg(target_os = "windows")]
    {
        return Box::new(windows::hotkey::WindowsChordListener::new());
    }
    #[cfg(target_os = "linux")]
    {
        if !is_wayland() {
            return Box::new(linux::X11ChordListener::new());
        }
    }
    #[cfg(target_os = "macos")]
    {
        return Box::new(macos::MacChordListener::new());
    }
    Box::new(mock::NullChordListener::default())
}

/// Creates the platform default pointer backend. Unsupported platforms return
/// an unsupported backend; use [`mock::RecordingPointerBackend`] for simulation.
pub fn default_pointer_backend() -> Result<Box<dyn PointerBackend>, PlatformError> {
    #[cfg(target_os = "windows")]
    {
        return Ok(Box::new(windows::injector::WindowsPointerBackend::new()?));
    }
    #[cfg(all(target_os = "linux", not(test)))]
    {
        if !is_wayland() {
            return Ok(Box::new(linux::X11PointerBackend::new()?));
        }
    }
    #[cfg(target_os = "macos")]
    {
        return Ok(Box::new(macos::MacPointerBackend::new()?));
    }
    Ok(Box::new(mock::UnsupportedPointerBackend))
}

/// Creates the platform default display provider.
pub fn default_display_provider() -> Box<dyn DisplayProvider> {
    #[cfg(target_os = "windows")]
    {
        return Box::new(windows::displays::WindowsDisplayProvider::new());
    }
    #[cfg(target_os = "linux")]
    {
        return Box::new(linux::X11DisplayProvider::new());
    }
    #[cfg(target_os = "macos")]
    {
        return Box::new(macos::MacDisplayProvider::new());
    }
    #[allow(unreachable_code)]
    Box::new(mock::SingleDisplayProvider::default())
}

/// Creates the platform default foreground monitor.
pub fn default_foreground_monitor() -> Box<dyn ForegroundMonitor> {
    #[cfg(target_os = "windows")]
    {
        return Box::new(windows::displays::WindowsForegroundMonitor::new());
    }
    #[cfg(all(target_os = "linux", not(test)))]
    {
        if !is_wayland() {
            if let Ok(monitor) = linux::X11ForegroundMonitor::try_new() {
                return Box::new(monitor);
            }
        }
    }
    Box::new(mock::NullForegroundMonitor)
}

/// Crate identifier used in diagnostics.
pub const COMPONENT: &str = "heimdall-platform";
