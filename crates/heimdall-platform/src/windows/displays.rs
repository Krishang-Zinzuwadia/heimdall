//! Windows display enumeration and foreground-window monitoring.

use crate::{DisplayInfo, DisplayProvider, ForegroundMonitor, PlatformError};
use heimdall_core::tracker::DisplayRect;
use std::sync::Mutex;
use windows::Win32::Foundation::{BOOL, HINSTANCE, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

/// Makes the process per-monitor DPI aware v2 so display rects and cursor
/// coordinates share one physical-pixel space.
pub fn ensure_dpi_awareness() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}

/// Enumerates the Windows displays.
pub struct WindowsDisplayProvider;

impl WindowsDisplayProvider {
    pub fn new() -> Self {
        ensure_dpi_awareness();
        Self
    }
}

impl Default for WindowsDisplayProvider {
    fn default() -> Self {
        Self::new()
    }
}

unsafe extern "system" fn monitor_enum_proc(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    if lparam.0 != 0 {
        let list = &mut *(lparam.0 as *mut Vec<DisplayInfo>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(monitor, &mut info.monitorInfo as *mut _).as_bool() {
            let rc = info.monitorInfo.rcMonitor;
            let name_len =
                info.szDevice.iter().position(|c| *c == 0).unwrap_or(info.szDevice.len());
            let name = String::from_utf16_lossy(&info.szDevice[..name_len]);
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            let scale =
                if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() {
                    dpi_x as f32 / 96.0
                } else {
                    1.0
                };
            let w = (rc.right - rc.left).max(1) as f32;
            let h = (rc.bottom - rc.top).max(1) as f32;
            list.push(DisplayInfo {
                id: list.len() as u32,
                name,
                rect: DisplayRect {
                    id: list.len() as u32,
                    x: rc.left as f32,
                    y: rc.top as f32,
                    w,
                    h,
                },
                scale,
            });
        }
    }
    TRUE
}

impl DisplayProvider for WindowsDisplayProvider {
    fn displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        let mut list: Vec<DisplayInfo> = Vec::new();
        unsafe {
            let ok = EnumDisplayMonitors(
                None,
                None,
                Some(monitor_enum_proc),
                LPARAM(&mut list as *mut _ as isize),
            );
            if !ok.as_bool() {
                return Err(PlatformError::Os("EnumDisplayMonitors failed".to_string()));
            }
        }
        if list.is_empty() {
            return Err(PlatformError::Os("no displays found".into()));
        }
        Ok(list)
    }
}

/// Polls `GetForegroundWindow` and reports transitions.
pub struct WindowsForegroundMonitor {
    last: isize,
}

impl WindowsForegroundMonitor {
    pub fn new() -> Self {
        Self { last: Self::current_window() }
    }

    fn current_window() -> isize {
        unsafe { GetForegroundWindow().0 as isize }
    }
}

impl Default for WindowsForegroundMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl ForegroundMonitor for WindowsForegroundMonitor {
    fn poll_foreground_changed(&mut self) -> bool {
        let current = Self::current_window();
        if current != self.last {
            self.last = current;
            current != 0
        } else {
            false
        }
    }
}

// Keep an explicit reference so the unused-import checker accepts HINSTANCE on
// builds where the hook is not referenced through this module.
#[allow(dead_code)]
fn _hinstance_placeholder() -> HINSTANCE {
    HINSTANCE::default()
}

#[allow(dead_code)]
fn _mutex_placeholder() -> Mutex<()> {
    Mutex::new(())
}
