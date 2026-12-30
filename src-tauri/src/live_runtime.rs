//! Persistent live runtime thread for the desktop shell (M4.2).
//!
//! Owns the [`LivePump`] loop that drives the shared `Controller` while the
//! app runs: it drains chord actions from the platform hotkey listener, ticks
//! timers, pumps camera frames while armed, and emits controller events to
//! the UI/overlay/indicator. Demo sessions and live blink setup set their
//! mode flags, which park the pump (so the scripted demo keeps full control of
//! the controller and the blink routine owns the camera) and resume it when
//! they finish.
//!
//! The [`LivePump`] itself lives in [`crate::AppState`] behind a mutex so the
//! quit path and settings commands can stop/restart the chord listener. Lock
//! order is always `live_pump` → `controller`.

use crate::demo;
use crate::AppState;
use heimdall_app::live::LivePump;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

/// Records a live-pipeline error for the UI notice banner.
pub fn set_live_error(app: &AppHandle, message: String) {
    let state = app.state::<AppState>();
    let lock = state.live_error.lock();
    if let Ok(mut slot) = lock {
        *slot = Some(message);
    }
    let _ = app.emit("heimdall://live-error", "live pipeline error");
}

/// Clears the live error banner.
pub fn clear_live_error(app: &AppHandle) {
    let state = app.state::<AppState>();
    let lock = state.live_error.lock();
    if let Ok(mut slot) = lock {
        *slot = None;
    }
}

/// Spawns the persistent live runtime thread exactly once. Idempotent.
pub fn spawn_live_runtime(app: AppHandle) {
    let state = app.state::<AppState>();
    if state.live_thread_alive.swap(true, Ordering::SeqCst) {
        return;
    }
    state.live_abort.store(false, Ordering::SeqCst);
    let handle = app.clone();
    let spawned = std::thread::Builder::new().name("heimdall-live".into()).spawn(move || {
        run_live_thread(&handle);
        let state = handle.state::<AppState>();
        state.live_thread_alive.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        let state = app.state::<AppState>();
        state.live_thread_alive.store(false, Ordering::SeqCst);
        set_live_error(&app, "failed to spawn the live runtime thread".into());
    }
}

/// Stops the chord listener and disarms the controller. Called from the quit
/// path so the hotkey hooks are released and the camera is closed before the
/// process exits.
pub fn teardown_before_exit(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.live_abort.store(true, Ordering::SeqCst);
    state.demo_abort.store(true, Ordering::SeqCst);

    // Stop the hotkey listener first so no new chords arrive mid-teardown.
    if let Ok(mut pump) = state.live_pump.lock() {
        pump.set_enabled(false);
        pump.stop_listener();
    }

    // Disarm (closes the camera through the controller's own teardown).
    let events = match state.controller.lock() {
        Ok(mut ctrl) => {
            if ctrl.state().is_armed() {
                ctrl.handle_chord_action(
                    heimdall_core::chord_detector::ChordAction::CancelKey,
                    demo::now_ms(),
                )
            } else {
                Vec::new()
            }
        }
        Err(_) => Vec::new(),
    };
    demo::emit_controller_events(app, events);

    // Give the demo/blink threads a moment to notice the abort flags so they
    // release the camera before the process goes away.
    for _ in 0..40 {
        let state = app.state::<AppState>();
        let demo = state.demo_running.load(Ordering::SeqCst);
        let blink = state.blink_running.load(Ordering::SeqCst);
        if !demo && !blink {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Runs the live pump loop until `live_abort` is set.
fn run_live_thread(app: &AppHandle) {
    let state = app.state::<AppState>();

    // Start the chord listener from the current config.
    let config = state.controller.lock().map(|ctrl| ctrl.config().clone()).unwrap_or_default();
    match state.live_pump.lock() {
        Ok(mut pump) => {
            if let Err(e) = pump.start_listener(&config) {
                set_live_error(app, format!("starting hotkey listener failed: {e}"));
            }
        }
        Err(_) => set_live_error(app, "live pump lock poisoned".into()),
    }

    let mut listener_retry_ms: u64 = 0_u64;
    loop {
        let now = demo::now_ms();
        {
            let state = app.state::<AppState>();
            if state.live_abort.load(Ordering::SeqCst) {
                break;
            }
        }

        let demo = app.state::<AppState>().demo_mode.load(Ordering::SeqCst);
        let blink = app.state::<AppState>().blink_running.load(Ordering::SeqCst);

        // Settings changes request a listener restart (not while a demo or
        // blink routine owns the controller).
        if !demo && !blink {
            let restart = app.state::<AppState>().listener_restart.swap(false, Ordering::SeqCst);
            if restart {
                let state = app.state::<AppState>();
                let config = state.controller.lock().map(|ctrl| ctrl.config().clone()).ok();
                let restarted = match (state.live_pump.lock(), config) {
                    (Ok(mut pump), Some(cfg)) => {
                        pump.restart_listener(&cfg).map_err(|e| e.to_string()).map(|_| ())
                    }
                    (Ok(mut pump), None) => {
                        pump.stop_listener();
                        Ok(())
                    }
                    _ => Ok(()),
                };
                if let Err(e) = restarted {
                    set_live_error(app, format!("restarting hotkey listener failed: {e}"));
                }
            }
        }

        if demo || blink {
            // Demo/blink own the controller and camera; park the pump.
            let state = app.state::<AppState>();
            if let Ok(mut pump) = state.live_pump.lock() {
                if pump.is_enabled() {
                    pump.set_enabled(false);
                }
            }
            std::thread::sleep(Duration::from_millis(15));
            continue;
        }

        {
            let state = app.state::<AppState>();
            let pump_lock = state.live_pump.lock();
            if let Ok(mut pump) = pump_lock {
                if !pump.is_enabled() {
                    pump.set_enabled(true);
                }
                // Retry a failed listener roughly every two seconds.
                if !pump.has_listener() && now.saturating_sub(listener_retry_ms) >= 2_000 {
                    listener_retry_ms = now;
                    let config = state
                        .controller
                        .lock()
                        .map(|ctrl| ctrl.config().clone())
                        .unwrap_or_default();
                    if let Err(e) = pump.start_listener(&config) {
                        set_live_error(app, format!("starting hotkey listener failed: {e}"));
                    }
                }
            }
        }

        // One pump step against the shared controller.
        let (events, armed) = {
            let state = app.state::<AppState>();
            let mut pump = match state.live_pump.lock() {
                Ok(guard) => guard,
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(15));
                    continue;
                }
            };
            let mut ctrl = match state.controller.lock() {
                Ok(guard) => guard,
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(15));
                    continue;
                }
            };
            let events = pump.step(&mut ctrl, now);
            let armed = ctrl.state().is_armed();
            (events, armed)
        };
        if !events.is_empty() {
            demo::emit_controller_events(app, events);
        }

        std::thread::sleep(Duration::from_millis(if armed { 8 } else { 15 }));
    }

    // Teardown: stop the listener and disarm so the camera is closed.
    let state = app.state::<AppState>();
    if let Ok(mut pump) = state.live_pump.lock() {
        pump.set_enabled(false);
        pump.stop_listener();
    }
    let events = match state.controller.lock() {
        Ok(mut ctrl) => {
            if ctrl.state().is_armed() {
                ctrl.handle_chord_action(
                    heimdall_core::chord_detector::ChordAction::CancelKey,
                    demo::now_ms(),
                )
            } else {
                Vec::new()
            }
        }
        Err(_) => Vec::new(),
    };
    demo::emit_controller_events(app, events);
}

/// Convenience wrapper for the `Arc<Mutex<LivePump>>` stored in [`AppState`].
pub type PumpHandle = Arc<Mutex<LivePump>>;
