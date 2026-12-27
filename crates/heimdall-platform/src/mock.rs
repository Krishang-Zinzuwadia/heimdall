//! Mock/recording platform backends used by simulation, the CLI, and tests.

use crate::{
    ChordListener, DisplayInfo, DisplayProvider, ForegroundMonitor, ListenerConfig, PlatformError,
    PointerBackend,
};
use heimdall_core::chord::ModifierMask;
use heimdall_core::chord_detector::ChordAction;
use heimdall_core::intent::ClickButton;
use heimdall_core::tracker::{DisplayRect, Point};
use serde::{Deserialize, Serialize};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

/// One recorded pointer event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PointerAction {
    Move { x: f32, y: f32 },
    Click { button: ClickButton, x: Option<f32>, y: Option<f32> },
}

#[derive(Debug, Default)]
struct Recorder {
    actions: Vec<PointerAction>,
    cursor: Option<Point>,
    fail_next: bool,
}

/// In-memory pointer backend that records every move and click.
#[derive(Debug, Clone, Default)]
pub struct RecordingPointerBackend {
    inner: Arc<Mutex<Recorder>>,
}

impl RecordingPointerBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn actions(&self) -> Vec<PointerAction> {
        self.inner.lock().map(|r| r.actions.clone()).unwrap_or_default()
    }

    pub fn take_actions(&self) -> Vec<PointerAction> {
        self.inner.lock().map(|mut r| std::mem::take(&mut r.actions)).unwrap_or_default()
    }

    pub fn cursor(&self) -> Option<Point> {
        self.inner.lock().ok().and_then(|r| r.cursor)
    }

    pub fn action_count(&self) -> usize {
        self.inner.lock().map(|r| r.actions.len()).unwrap_or(0)
    }

    pub fn click_count(&self) -> usize {
        self.inner
            .lock()
            .map(|r| r.actions.iter().filter(|a| matches!(a, PointerAction::Click { .. })).count())
            .unwrap_or(0)
    }

    /// Makes the next move/click fail (used to exercise injector-failure paths).
    pub fn set_fail_next(&self, fail: bool) {
        if let Ok(mut r) = self.inner.lock() {
            r.fail_next = fail;
        }
    }

    fn take_failure(&self) -> Result<(), PlatformError> {
        let mut guard = self.inner.lock().map_err(|_| PlatformError::Os("lock poisoned".into()))?;
        if guard.fail_next {
            guard.fail_next = false;
            Err(PlatformError::Os("injected pointer failure".into()))
        } else {
            Ok(())
        }
    }
}

impl PointerBackend for RecordingPointerBackend {
    fn move_pointer(&mut self, x: f32, y: f32) -> Result<(), PlatformError> {
        self.take_failure()?;
        let mut guard = self.inner.lock().map_err(|_| PlatformError::Os("lock poisoned".into()))?;
        guard.cursor = Some(Point::new(x, y));
        guard.actions.push(PointerAction::Move { x, y });
        Ok(())
    }

    fn click(&mut self, button: ClickButton) -> Result<(), PlatformError> {
        self.take_failure()?;
        let mut guard = self.inner.lock().map_err(|_| PlatformError::Os("lock poisoned".into()))?;
        let cursor = guard.cursor;
        guard.actions.push(PointerAction::Click {
            button,
            x: cursor.map(|c| c.x),
            y: cursor.map(|c| c.y),
        });
        Ok(())
    }

    fn cursor_pos(&self) -> Option<Point> {
        self.inner.lock().ok().and_then(|r| r.cursor)
    }

    fn name(&self) -> &str {
        "recording"
    }
}

/// No-op chord listener for platforms/simulation without global hooks.
#[derive(Debug, Default)]
pub struct NullChordListener {
    modifiers: ModifierMask,
}

impl ChordListener for NullChordListener {
    fn start(
        &mut self,
        _config: ListenerConfig,
        _tx: Sender<ChordAction>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn stop(&mut self) {}

    fn physical_modifiers(&self) -> ModifierMask {
        self.modifiers
    }

    fn set_armed(&self, _armed: bool) {}
}

/// Pointer backend that reports unsupported on platforms without an adapter.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedPointerBackend;

impl PointerBackend for UnsupportedPointerBackend {
    fn move_pointer(&mut self, _x: f32, _y: f32) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("pointer injection is not available".into()))
    }

    fn click(&mut self, _button: ClickButton) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("click injection is not available".into()))
    }

    fn cursor_pos(&self) -> Option<Point> {
        None
    }

    fn name(&self) -> &str {
        "unsupported"
    }
}

/// Single-display provider with a 1920x1080 primary display at the origin.
#[derive(Debug, Clone, PartialEq)]
pub struct SingleDisplayProvider {
    pub display: DisplayInfo,
}

impl SingleDisplayProvider {
    pub fn new(display: DisplayInfo) -> Self {
        Self { display }
    }
}

impl Default for SingleDisplayProvider {
    fn default() -> Self {
        Self {
            display: DisplayInfo {
                id: 0,
                name: "mock-1920x1080".into(),
                rect: DisplayRect { id: 0, x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 },
                scale: 1.0,
            },
        }
    }
}

impl DisplayProvider for SingleDisplayProvider {
    fn displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        Ok(vec![self.display.clone()])
    }
}

/// Foreground monitor that never reports a change.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullForegroundMonitor;

impl ForegroundMonitor for NullForegroundMonitor {
    fn poll_foreground_changed(&mut self) -> bool {
        false
    }
}
