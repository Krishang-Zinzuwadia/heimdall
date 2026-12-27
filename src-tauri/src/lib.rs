//! Heimdall desktop application (Tauri 2 shell).
//!
//! Exposes settings, calibration/blink UI, profile management, onboarding,
//! diagnostics, and the overlay HUD. In Phase 3 the controller is driven by
//! the deterministic scripted vision backend so every UI flow is runnable
//! without camera hardware; the hardware ONNX pipeline is wired in Phase 4.

pub mod demo;
pub mod overlay;

use demo::DemoMode;
use heimdall_app::controller::{Controller, ControllerDeps, ControllerOptions};
use heimdall_app::performance::PerformanceSnapshot;
use heimdall_app::profile_store::ProfileStore;
use heimdall_config::{Config, HotkeyMode, Paths};
use heimdall_core::calibration::{ProfileStatus, ValidationMetrics, ValidationStatus};
use heimdall_core::chord::Chord;
use heimdall_core::intent::RightClickMode;
use heimdall_core::session::SessionState;
use heimdall_core::tracker::SmoothingKind;
use heimdall_platform::mock::{
    NullForegroundMonitor, RecordingPointerBackend, SingleDisplayProvider,
};
use heimdall_vision::camera::NoopFrameSource;
use heimdall_vision::scripted::{ScriptedSample, ScriptedVisionProcessor, VisionStateHandle};
use overlay::OverlayProbe;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, State};

/// Global application state managed by Tauri.
pub struct AppState {
    pub paths: Paths,
    pub store: ProfileStore,
    pub controller: Mutex<Controller>,
    pub vision_handle: VisionStateHandle,
    pub pointer: RecordingPointerBackend,
    pub demo_running: AtomicBool,
    pub demo_abort: AtomicBool,
    pub overlay_probe: Mutex<OverlayProbe>,
}

// --- Views ---------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct DisplayView {
    pub id: u32,
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CalibrationSummaryView {
    pub status: String,
    pub valid: bool,
    pub median_deg: f32,
    pub p90_deg: f32,
    pub max_deg: f32,
    pub fingerprint: String,
    pub display_id: String,
    pub created_at: String,
    pub profile_status: String,
    pub sample_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct IntentSummaryView {
    pub intent_blink_min_ms: u32,
    pub intent_blink_max_ms: u32,
    pub wink_min_ms: u32,
    pub wink_passed: bool,
    pub dwell_only: bool,
    pub natural_blink_median_ms: Option<u32>,
    pub natural_blink_p99_ms: Option<u32>,
    pub trial_durations_ms: Vec<u32>,
    pub wink_passed_in_config: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusView {
    pub state: String,
    pub epoch: u64,
    pub demo_running: bool,
    pub calibration_valid: bool,
    pub calibration: Option<CalibrationSummaryView>,
    pub intent_profile: Option<IntentSummaryView>,
    pub has_pending_calibration: bool,
    pub overlay_probe: OverlayProbe,
    pub frames_processed: u64,
    pub clicks_injected: u32,
    pub active_display: DisplayView,
    pub displays: Vec<DisplayView>,
    pub chord: String,
    pub data_dir: String,
    pub config_file: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SettingsView {
    pub chord: String,
    pub platform_default_chord: String,
    pub mode: String,
    pub arm_grace_ms: u64,
    pub gaze_valid_required_ms: u64,
    pub face_lost_disarm_ms: u64,
    pub dwell_ms: u32,
    pub click_cooldown_ms: u32,
    pub rearm_move_deg: f32,
    pub intent_blink_min_ms: u32,
    pub intent_blink_max_ms: u32,
    pub wink_min_ms: u32,
    pub right_click: String,
    pub deadband_deg: f32,
    pub smoothing: String,
    pub mouse_preempt_px: f32,
    pub vision_fps: u32,
    pub vision_model: String,
    pub overlay_enabled: bool,
    pub debug_recording: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SettingsInput {
    pub chord: String,
    pub mode: String,
    pub arm_grace_ms: u64,
    pub gaze_valid_required_ms: u64,
    pub face_lost_disarm_ms: u64,
    pub dwell_ms: u32,
    pub click_cooldown_ms: u32,
    pub rearm_move_deg: f32,
    pub intent_blink_min_ms: u32,
    pub intent_blink_max_ms: u32,
    pub wink_min_ms: u32,
    pub right_click: String,
    pub deadband_deg: f32,
    pub smoothing: String,
    pub mouse_preempt_px: f32,
    pub vision_fps: u32,
    pub vision_model: String,
    pub overlay_enabled: bool,
    pub debug_recording: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticsView {
    pub status: StatusView,
    pub pointer_actions: usize,
    pub pointer_clicks: usize,
    pub blink_setup_phase: Option<String>,
    pub vision_name: String,
    pub config_file: String,
    pub config_toml: String,
    pub overlay: OverlayProbe,
    pub performance: PerformanceSnapshot,
    pub platform: String,
    pub version: String,
}

// --- View builders -------------------------------------------------------

fn state_name(state: SessionState) -> String {
    match state {
        SessionState::Disarmed => "disarmed",
        SessionState::Arming => "arming",
        SessionState::Calibrating => "calibrating",
        SessionState::Tracking => "tracking",
        SessionState::Paused => "paused",
        SessionState::Disarming => "disarming",
        SessionState::Fault => "fault",
    }
    .to_string()
}

fn validation_name(status: ValidationStatus) -> String {
    match status {
        ValidationStatus::Pass => "pass",
        ValidationStatus::Warn => "warn",
        ValidationStatus::Fail => "fail",
        ValidationStatus::Unvalidated => "unvalidated",
    }
    .to_string()
}

fn profile_status_name(status: ProfileStatus) -> String {
    match status {
        ProfileStatus::Valid => "valid",
        ProfileStatus::Degraded => "degraded",
        ProfileStatus::Unvalidated => "unvalidated",
        ProfileStatus::Stale => "stale",
    }
    .to_string()
}

fn settings_view(cfg: &Config) -> SettingsView {
    SettingsView {
        chord: cfg.effective_chord().to_string(),
        platform_default_chord: Chord::platform_default().to_string(),
        mode: match cfg.hotkey.mode {
            HotkeyMode::Toggle => "toggle",
            HotkeyMode::Hold => "hold",
        }
        .into(),
        arm_grace_ms: cfg.activation.arm_grace_ms,
        gaze_valid_required_ms: cfg.activation.gaze_valid_required_ms,
        face_lost_disarm_ms: cfg.activation.face_lost_disarm_ms,
        dwell_ms: cfg.intent.dwell_ms,
        click_cooldown_ms: cfg.intent.click_cooldown_ms,
        rearm_move_deg: cfg.intent.rearm_move_deg,
        intent_blink_min_ms: cfg.intent.intent_blink_min_ms,
        intent_blink_max_ms: cfg.intent.intent_blink_max_ms,
        wink_min_ms: cfg.intent.wink_min_ms,
        right_click: match cfg.intent.right_click {
            RightClickMode::Off => "off",
            RightClickMode::Wink => "wink",
        }
        .into(),
        deadband_deg: cfg.cursor.deadband_deg,
        smoothing: match cfg.cursor.smoothing {
            SmoothingKind::OneEuro => "one_euro",
            SmoothingKind::Kalman => "kalman",
            SmoothingKind::None => "none",
        }
        .into(),
        mouse_preempt_px: cfg.cursor.mouse_preempt_px,
        vision_fps: cfg.vision.fps,
        vision_model: cfg.vision.model.clone(),
        overlay_enabled: cfg.overlay.enabled,
        debug_recording: cfg.privacy.debug_recording,
    }
}

fn apply_settings_input(cfg: &mut Config, input: &SettingsInput) -> Result<(), String> {
    let chord_text = input.chord.trim();
    cfg.hotkey.chord = if chord_text.is_empty() {
        None
    } else {
        Some(Chord::parse(chord_text).map_err(|e| format!("invalid chord: {e}"))?)
    };
    cfg.hotkey.mode = match input.mode.as_str() {
        "toggle" => HotkeyMode::Toggle,
        "hold" => HotkeyMode::Hold,
        other => return Err(format!("invalid mode '{other}' (expected toggle or hold)")),
    };
    cfg.intent.right_click = match input.right_click.as_str() {
        "off" => RightClickMode::Off,
        "wink" => RightClickMode::Wink,
        other => return Err(format!("invalid right_click '{other}' (expected off or wink)")),
    };
    cfg.cursor.smoothing = match input.smoothing.as_str() {
        "one_euro" => SmoothingKind::OneEuro,
        "kalman" => SmoothingKind::Kalman,
        "none" => SmoothingKind::None,
        other => {
            return Err(format!("invalid smoothing '{other}' (expected one_euro, kalman, or none)"))
        }
    };
    cfg.activation.arm_grace_ms = input.arm_grace_ms;
    cfg.activation.gaze_valid_required_ms = input.gaze_valid_required_ms;
    cfg.activation.face_lost_disarm_ms = input.face_lost_disarm_ms;
    cfg.intent.dwell_ms = input.dwell_ms;
    cfg.intent.click_cooldown_ms = input.click_cooldown_ms;
    cfg.intent.rearm_move_deg = input.rearm_move_deg;
    cfg.intent.intent_blink_min_ms = input.intent_blink_min_ms;
    cfg.intent.intent_blink_max_ms = input.intent_blink_max_ms;
    cfg.intent.wink_min_ms = input.wink_min_ms;
    cfg.cursor.deadband_deg = input.deadband_deg;
    cfg.cursor.mouse_preempt_px = input.mouse_preempt_px;
    cfg.vision.fps = input.vision_fps;
    cfg.vision.model = input.vision_model.trim().to_string();
    cfg.overlay.enabled = input.overlay_enabled;
    cfg.privacy.debug_recording = input.debug_recording;
    cfg.validate().map_err(|issues| {
        issues.iter().map(|i| format!("{}: {}", i.field, i.message)).collect::<Vec<_>>().join("; ")
    })?;
    Ok(())
}

fn status_view(state: &AppState) -> StatusView {
    let probe = state.overlay_probe.lock().map(|p| p.clone()).unwrap_or_default();
    let (
        controller_state,
        epoch,
        calibration_valid,
        calibration,
        intent_profile,
        pending,
        frames_processed,
        clicks_injected,
        active_display,
        displays,
    ) = {
        let ctrl = match state.controller.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let displays: Vec<DisplayView> = ctrl
            .displays()
            .iter()
            .map(|d| DisplayView {
                id: d.id,
                name: d.name.clone(),
                x: d.rect.x,
                y: d.rect.y,
                width: d.rect.w,
                height: d.rect.h,
                scale: d.scale,
                active: d.id == ctrl.active_display().id,
            })
            .collect();
        let active = ctrl.active_display().clone();
        let active_view = DisplayView {
            id: active.id,
            name: active.name.clone(),
            x: active.rect.x,
            y: active.rect.y,
            width: active.rect.w,
            height: active.rect.h,
            scale: active.scale,
            active: true,
        };
        let calibration = ctrl.calibration().map(|profile| {
            let display = profile.mapping.displays.first();
            let validation =
                display.map(|d| d.validation).unwrap_or_else(ValidationMetrics::unvalidated);
            CalibrationSummaryView {
                status: validation_name(validation.status),
                valid: ctrl.calibration_valid(),
                median_deg: validation.median_deg,
                p90_deg: validation.p90_deg,
                max_deg: validation.max_deg,
                fingerprint: profile.layout_fingerprint.clone(),
                display_id: display.map(|d| d.display_id.clone()).unwrap_or_default(),
                created_at: profile.created_at.clone(),
                profile_status: profile_status_name(profile.status),
                sample_count: validation.sample_count,
            }
        });
        let intent_profile = ctrl.intent_profile().map(|p| IntentSummaryView {
            intent_blink_min_ms: p.thresholds.intent_blink_min_ms,
            intent_blink_max_ms: p.thresholds.intent_blink_max_ms,
            wink_min_ms: p.thresholds.wink_min_ms,
            wink_passed: p.wink_passed,
            dwell_only: p.dwell_only,
            natural_blink_median_ms: p.natural_blink_median_ms,
            natural_blink_p99_ms: p.natural_blink_p99_ms,
            trial_durations_ms: p.trial_durations_ms.clone(),
            wink_passed_in_config: ctrl.config().intent.right_click == RightClickMode::Wink,
        });
        (
            state_name(ctrl.state()),
            ctrl.epoch().0,
            ctrl.calibration_valid(),
            calibration,
            intent_profile,
            ctrl.has_pending_calibration(),
            ctrl.frames_processed(),
            ctrl.clicks_injected(),
            active_view,
            displays,
        )
    };

    StatusView {
        state: controller_state,
        epoch,
        demo_running: state.demo_running.load(Ordering::SeqCst),
        calibration_valid,
        calibration,
        intent_profile,
        has_pending_calibration: pending,
        overlay_probe: probe,
        frames_processed,
        clicks_injected,
        active_display,
        displays,
        chord: state
            .controller
            .lock()
            .map(|c| c.config().effective_chord().to_string())
            .unwrap_or_default(),
        data_dir: state.paths.root().display().to_string(),
        config_file: state.paths.config_file().display().to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

fn lock_controller<'a>(
    state: &'a State<'_, AppState>,
) -> Result<MutexGuard<'a, Controller>, String> {
    state.controller.lock().map_err(|_| "controller lock poisoned".to_string())
}

// --- Commands ------------------------------------------------------------

#[tauri::command]
fn get_status(state: State<'_, AppState>) -> StatusView {
    status_view(&state)
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> Result<SettingsView, String> {
    let ctrl = lock_controller(&state)?;
    Ok(settings_view(ctrl.config()))
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    input: SettingsInput,
) -> Result<StatusView, String> {
    let events = {
        let mut ctrl = lock_controller(&state)?;
        let mut cfg = ctrl.config().clone();
        apply_settings_input(&mut cfg, &input)?;
        cfg.save(&state.paths).map_err(|e| e.to_string())?;
        let events = ctrl.apply_config(cfg, demo::now_ms());
        drop(ctrl);
        events
    };
    demo::emit_controller_events(&app, events);
    Ok(status_view(&state))
}

#[tauri::command]
fn reset_settings(app: AppHandle, state: State<'_, AppState>) -> Result<StatusView, String> {
    let cfg = Config::default();
    cfg.save(&state.paths).map_err(|e| e.to_string())?;
    let events = {
        let mut ctrl = lock_controller(&state)?;
        let events = ctrl.apply_config(cfg, demo::now_ms());
        drop(ctrl);
        events
    };
    demo::emit_controller_events(&app, events);
    Ok(status_view(&state))
}

#[tauri::command]
fn start_demo_session(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.demo_running.load(Ordering::SeqCst) {
        return Err("A demo session is already running.".into());
    }
    demo::spawn_demo(app.clone(), DemoMode::Session);
    Ok(())
}

#[tauri::command]
fn stop_demo(app: AppHandle) {
    demo::request_stop(&app);
}

#[tauri::command]
fn recalibrate(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.demo_running.load(Ordering::SeqCst) {
        return Err("Stop the running demo first.".into());
    }
    demo::recalibrate(&app);
    Ok(())
}

#[tauri::command]
fn run_blink_setup_demo(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.demo_running.load(Ordering::SeqCst) {
        return Err("A demo session is already running.".into());
    }
    demo::spawn_demo(app.clone(), DemoMode::BlinkSetup);
    Ok(())
}

#[tauri::command]
fn accept_calibration(app: AppHandle, accept: bool) -> Result<(), String> {
    let events = {
        let state = app.state::<AppState>();
        let mut ctrl =
            state.controller.lock().map_err(|_| "controller lock poisoned".to_string())?;
        ctrl.accept_pending_calibration(accept, demo::now_ms())
    };
    demo::emit_controller_events(&app, events);
    Ok(())
}

#[tauri::command]
fn delete_calibration(state: State<'_, AppState>) -> Result<StatusView, String> {
    state.store.delete_calibration().map_err(|e| e.to_string())?;
    {
        let mut ctrl = lock_controller(&state)?;
        ctrl.reload_profiles();
    }
    Ok(status_view(&state))
}

#[tauri::command]
fn rollback_calibration(state: State<'_, AppState>) -> Result<StatusView, String> {
    state.store.rollback_last().map_err(|e| e.to_string())?;
    {
        let mut ctrl = lock_controller(&state)?;
        ctrl.reload_profiles();
    }
    Ok(status_view(&state))
}

#[tauri::command]
fn delete_intent_profile(state: State<'_, AppState>) -> Result<StatusView, String> {
    state.store.delete_intent().map_err(|e| e.to_string())?;
    {
        let mut ctrl = lock_controller(&state)?;
        ctrl.reload_profiles();
    }
    Ok(status_view(&state))
}

#[tauri::command]
fn delete_all_data(app: AppHandle, state: State<'_, AppState>) -> Result<StatusView, String> {
    state.store.delete_all_data().map_err(|e| e.to_string())?;
    let events = {
        let mut ctrl = lock_controller(&state)?;
        let events = ctrl.apply_config(Config::default(), demo::now_ms());
        ctrl.reload_profiles();
        drop(ctrl);
        events
    };
    demo::emit_controller_events(&app, events);
    Ok(status_view(&state))
}

#[tauri::command]
fn get_diagnostics(state: State<'_, AppState>) -> Result<DiagnosticsView, String> {
    let (blink_phase, vision_name, config_toml, performance) = {
        let ctrl = lock_controller(&state)?;
        let phase = ctrl.blink_setup_phase().map(|p| format!("{p:?}"));
        let vision = ctrl.vision_name();
        let toml = toml::to_string_pretty(ctrl.config()).unwrap_or_default();
        let perf = ctrl.performance_snapshot();
        (phase, vision, toml, perf)
    };
    let overlay = state.overlay_probe.lock().map(|p| p.clone()).unwrap_or_default();
    Ok(DiagnosticsView {
        status: status_view(&state),
        pointer_actions: state.pointer.actions().len(),
        pointer_clicks: state.pointer.click_count(),
        blink_setup_phase: blink_phase,
        vision_name,
        config_file: state.paths.config_file().display().to_string(),
        config_toml,
        overlay,
        performance,
        platform: std::env::consts::OS.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

// --- Window / tray setup -------------------------------------------------

fn build_state() -> Result<AppState, Box<dyn std::error::Error>> {
    let paths = Paths::resolve();
    let _ = paths.ensure_dirs();
    let store = ProfileStore::new(paths.clone());
    let config = Config::load_resolving(None, &paths).unwrap_or_else(|_| Config::default());

    let mut options = ControllerOptions::new(config, paths.clone());
    options.model_id = "demo-scripted".into();
    options.model_version = "0".into();
    options.camera_name = "simulated".into();
    options.camera_id = "simulated".into();
    options.accept_degraded_calibration = true;

    let (vision, vision_handle) =
        ScriptedVisionProcessor::new("demo-scripted", ScriptedSample::no_face());
    let pointer = RecordingPointerBackend::new();
    let deps = ControllerDeps {
        vision: Box::new(vision),
        pointer: Box::new(pointer.clone()),
        displays: Box::new(SingleDisplayProvider::default()),
        foreground: Box::new(NullForegroundMonitor),
        camera: Box::new(NoopFrameSource::new()),
        store: store.clone(),
    };
    let controller =
        Controller::new(options, deps).map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

    Ok(AppState {
        paths,
        store,
        controller: Mutex::new(controller),
        vision_handle,
        pointer,
        demo_running: AtomicBool::new(false),
        demo_abort: AtomicBool::new(false),
        overlay_probe: Mutex::new(OverlayProbe::default()),
    })
}

fn create_overlay_window(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let overlay = tauri::WebviewWindowBuilder::new(
        app,
        "overlay",
        tauri::WebviewUrl::App("overlay.html".into()),
    )
    .title("Heimdall Overlay")
    .inner_size(1920.0, 1080.0)
    .position(0.0, 0.0)
    .transparent(true)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false)
    .resizable(false)
    .visible(false)
    .build()?;
    let _ = overlay.set_ignore_cursor_events(true);
    let probe = overlay::apply_overlay_glue(&overlay);
    if let Ok(mut slot) = app.state::<AppState>().overlay_probe.lock() {
        *slot = probe;
    }
    Ok(())
}

/// Creates the small always-on-top status pill (bottom-right of the primary
/// display). It is click-through, excluded from capture, and always visible so
/// the user can tell at a glance whether Heimdall is armed/active.
fn create_indicator_window(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let width = 248.0_f64;
    let height = 44.0_f64;
    let mut x = 32.0_f64;
    let mut y = 32.0_f64;
    if let Ok(Some(monitor)) = app.primary_monitor() {
        let scale = monitor.scale_factor();
        let size = monitor.size();
        let pos = monitor.position();
        let logical_w = size.width as f64 / scale;
        let logical_h = size.height as f64 / scale;
        x = pos.x as f64 / scale + logical_w - width - 18.0;
        y = pos.y as f64 / scale + logical_h - height - 64.0;
    }
    let indicator = tauri::WebviewWindowBuilder::new(
        app,
        "indicator",
        tauri::WebviewUrl::App("indicator.html".into()),
    )
    .title("Heimdall Status")
    .inner_size(width, height)
    .position(x, y)
    .transparent(true)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false)
    .resizable(false)
    .visible(true)
    .build()?;
    let _ = indicator.set_ignore_cursor_events(true);
    let _ = overlay::apply_overlay_glue(&indicator);
    Ok(())
}

fn build_tray(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let arm = MenuItem::with_id(app, "arm", "Arm demo session", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop", "Stop session", true, None::<&str>)?;
    let recal = MenuItem::with_id(app, "recalibrate", "Recalibrate", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Heimdall", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&arm, &stop, &recal, &settings, &sep, &quit])?;

    let mut builder = TrayIconBuilder::with_id("heimdall-tray")
        .menu(&menu)
        .tooltip("Heimdall")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "arm" => demo::spawn_demo(app.clone(), DemoMode::Session),
            "stop" => demo::request_stop(app),
            "recalibrate" => demo::recalibrate(app),
            "settings" => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            "quit" => app.exit(0),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// Acquires a process-wide single-instance lock (named mutex on Windows).
fn acquire_single_instance() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;
        let name: Vec<u16> = "Local\\HeimdallDesktopSingleton\0".encode_utf16().collect();
        unsafe {
            match CreateMutexW(None, true, PCWSTR(name.as_ptr())) {
                Ok(_handle) => GetLastError() != ERROR_ALREADY_EXISTS,
                Err(_) => true,
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

/// Launches the desktop application.
pub fn run() {
    if !acquire_single_instance() {
        // Another Heimdall desktop instance is already running.
        return;
    }
    tauri::Builder::default()
        .setup(|app| {
            let state = build_state()?;
            app.manage(state);
            create_overlay_window(app)?;
            create_indicator_window(app)?;
            build_tray(app)?;
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            get_settings,
            save_settings,
            reset_settings,
            start_demo_session,
            stop_demo,
            recalibrate,
            run_blink_setup_demo,
            accept_calibration,
            delete_calibration,
            rollback_calibration,
            delete_intent_profile,
            delete_all_data,
            get_diagnostics
        ])
        .run(tauri::generate_context!())
        .expect("error while running Heimdall");
}
