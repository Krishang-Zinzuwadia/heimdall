//! Overlay window native glue and click-through self-test (`docs/07` §2.3/§3.3).
//!
//! On Windows the overlay webview receives `WS_EX_LAYERED | WS_EX_TRANSPARENT |
//! WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` so it never blocks clicks or steals
//! focus, plus `WDA_EXCLUDEFROMCAPTURE` where supported. The probe result is
//! exposed in diagnostics; if click-through styles cannot be applied the UI
//! recommends disabling the overlay (tracking continues safely).

use serde::{Deserialize, Serialize};

/// Result of probing the overlay window's native click-through state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayProbe {
    pub click_through_ok: bool,
    pub native_styles_applied: bool,
    pub capture_excluded: bool,
    pub message: String,
}

impl Default for OverlayProbe {
    fn default() -> Self {
        Self {
            click_through_ok: false,
            native_styles_applied: false,
            capture_excluded: false,
            message: "overlay glue not probed yet".into(),
        }
    }
}

#[cfg(target_os = "windows")]
pub fn apply_overlay_glue(window: &tauri::WebviewWindow) -> OverlayProbe {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowDisplayAffinity, SetWindowLongPtrW, GWL_EXSTYLE,
        WDA_EXCLUDEFROMCAPTURE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT,
    };

    let Ok(hwnd) = window.hwnd() else {
        return OverlayProbe {
            click_through_ok: false,
            native_styles_applied: false,
            capture_excluded: false,
            message: "unable to obtain the overlay window handle".into(),
        };
    };
    let raw = hwnd.0 as isize;
    let handle = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        let current = GetWindowLongPtrW(handle, GWL_EXSTYLE);
        let desired =
            (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0)
                as isize;
        SetWindowLongPtrW(handle, GWL_EXSTYLE, current | desired);
        let after = GetWindowLongPtrW(handle, GWL_EXSTYLE);
        let required = (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize;
        let styles_ok = (after & required) == required;
        let capture_excluded = SetWindowDisplayAffinity(handle, WDA_EXCLUDEFROMCAPTURE).is_ok();
        OverlayProbe {
            click_through_ok: styles_ok,
            native_styles_applied: styles_ok,
            capture_excluded,
            message: if styles_ok {
                "Windows layered click-through overlay styles applied".into()
            } else {
                "failed to apply click-through styles; disable the overlay if it blocks clicks"
                    .into()
            },
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn apply_overlay_glue(_window: &tauri::WebviewWindow) -> OverlayProbe {
    OverlayProbe {
        click_through_ok: true,
        native_styles_applied: false,
        capture_excluded: false,
        message: "webview click-through enabled; native overlay glue for this OS lands in Phase 4"
            .into(),
    }
}
