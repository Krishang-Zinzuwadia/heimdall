//! Windows pointer/click injection via `SendInput`.
//!
//! The process is per-monitor DPI aware (see [`super::displays::ensure_dpi_awareness`]),
//! so coordinates are physical virtual-desktop pixels. Synthetic moves are tagged
//! with [`OWN_INPUT_TAG`] in `dwExtraInfo` so mouse-preemption logic can ignore
//! our own cursor movements.

use crate::{PlatformError, PointerBackend};
use heimdall_core::intent::ClickButton;
use heimdall_core::tracker::Point;
use std::time::Duration;
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, MOUSE_EVENT_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};

/// `dwExtraInfo` tag identifying input injected by Heimdall ("HEIM").
pub const OWN_INPUT_TAG: usize = 0x4845_494D;

/// Windows pointer backend using absolute virtual-desktop `SendInput` moves and
/// atomic left/right button taps.
#[derive(Debug)]
pub struct WindowsPointerBackend {
    tap_hold_ms: u64,
    last_injected: Option<Point>,
}

impl WindowsPointerBackend {
    pub fn new() -> Result<Self, PlatformError> {
        super::displays::ensure_dpi_awareness();
        Ok(Self { tap_hold_ms: 35, last_injected: None })
    }

    pub fn with_tap_hold_ms(mut self, tap_hold_ms: u64) -> Self {
        self.tap_hold_ms = tap_hold_ms.clamp(20, 80);
        self
    }

    pub fn last_injected(&self) -> Option<Point> {
        self.last_injected
    }

    fn virtual_screen() -> (i32, i32, i32, i32) {
        unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
                GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
            )
        }
    }

    fn send_mouse(
        flags: MOUSE_EVENT_FLAGS,
        dx: i32,
        dy: i32,
        extra_info: usize,
    ) -> Result<(), PlatformError> {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: extra_info,
                },
            },
        };
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            Err(PlatformError::Os(format!("SendInput failed: {}", std::io::Error::last_os_error())))
        } else {
            Ok(())
        }
    }

    fn send_button(&self, down: bool, right: bool) -> Result<(), PlatformError> {
        let flag = match (down, right) {
            (true, false) => MOUSEEVENTF_LEFTDOWN,
            (false, false) => MOUSEEVENTF_LEFTUP,
            (true, true) => MOUSEEVENTF_RIGHTDOWN,
            (false, true) => MOUSEEVENTF_RIGHTUP,
        };
        Self::send_mouse(flag, 0, 0, OWN_INPUT_TAG)
    }
}

impl PointerBackend for WindowsPointerBackend {
    fn move_pointer(&mut self, x: f32, y: f32) -> Result<(), PlatformError> {
        let (vx, vy, vw, vh) = Self::virtual_screen();
        let nx = (((x - vx as f32) / vw as f32) * 65535.0).round().clamp(0.0, 65535.0) as i32;
        let ny = (((y - vy as f32) / vh as f32) * 65535.0).round().clamp(0.0, 65535.0) as i32;
        Self::send_mouse(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            nx,
            ny,
            OWN_INPUT_TAG,
        )?;
        self.last_injected = Some(Point::new(x, y));
        Ok(())
    }

    fn click(&mut self, button: ClickButton) -> Result<(), PlatformError> {
        let right = button == ClickButton::Right;
        self.send_button(true, right)?;
        std::thread::sleep(Duration::from_millis(self.tap_hold_ms));
        self.send_button(false, right)
    }

    fn cursor_pos(&self) -> Option<Point> {
        let mut point = POINT::default();
        unsafe {
            if GetCursorPos(&mut point).is_ok() {
                Some(Point::new(point.x as f32, point.y as f32))
            } else {
                None
            }
        }
    }

    fn name(&self) -> &str {
        "windows-sendinput"
    }
}
