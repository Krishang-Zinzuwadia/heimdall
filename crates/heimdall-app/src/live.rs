//! Live webcam runtime: controller/vision construction, chord listener and
//! camera pumping, physical-mouse preemption, and the live blink-setup driver.

use crate::blink_setup::{BlinkSetupEvent, BlinkSetupParams};
use crate::clock;
use crate::controller::{Controller, ControllerDeps, ControllerEvent, ControllerOptions};
use crate::models::{ensure_bundled_models, BUNDLED_MANIFEST_JSON};
use crate::profile_store::ProfileStore;
use anyhow::{anyhow, bail, Context, Result};
use heimdall_config::{Config, HotkeyMode, Paths};
use heimdall_core::chord::ModifierMask;
use heimdall_core::chord_detector::ChordAction;
use heimdall_core::session::SessionState;
use heimdall_core::tracker::Point;
use heimdall_platform::{
    default_chord_listener, default_display_provider, default_foreground_monitor,
    default_pointer_backend, ChordListener, ListenerConfig,
};
use heimdall_vision::{
    FrameSource, GazeEstimator, KeypointFaceDetector, ModelKind, ModelManifest, NokhwaFrameSource,
    OnnxGazeEstimator, OrtRuntime, QualityConfig, VisionProcessor, WebcamVision, YunetDetector,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

/// Options controlling the live runtime loop.
#[derive(Debug, Clone)]
pub struct LiveOptions {
    pub arm_on_start: bool,
    pub once: bool,
    pub duration_ms: Option<u64>,
    pub stop_after_tracking: bool,
}

impl Default for LiveOptions {
    fn default() -> Self {
        Self { arm_on_start: false, once: false, duration_ms: None, stop_after_tracking: false }
    }
}

/// Builds a live `WebcamVision` using the bundled models. `with_gaze` loads the
/// appearance gaze estimator as well (not needed for blink-only setup).
pub fn build_webcam_vision(
    paths: &Paths,
    min_face_ratio: f32,
    with_gaze: bool,
) -> Result<WebcamVision> {
    let _provision = ensure_bundled_models(paths).context("provisioning bundled models")?;
    let models_dir = paths.models_dir();
    let manifest = ModelManifest::parse(BUNDLED_MANIFEST_JSON).context("parsing manifest")?;
    let face_entry = manifest
        .entry_of_kind(ModelKind::FaceDetector)
        .ok_or_else(|| anyhow!("manifest has no face_detector entry"))?;
    let runtime = OrtRuntime::new().map_err(|e| anyhow!("ONNX Runtime init failed: {e}"))?;
    let face_size = face_entry.input.as_ref().map(|i| i.width).unwrap_or(0);
    let detector = YunetDetector::new(&runtime, &manifest, &models_dir, face_entry, face_size)
        .map_err(|e| anyhow!("loading face detector failed: {e}"))?;
    let detector: Box<dyn KeypointFaceDetector> = Box::new(detector);
    let gaze: Option<Box<dyn GazeEstimator>> = if with_gaze {
        let gaze_entry = manifest
            .entry_of_kind(ModelKind::GazeEstimator)
            .ok_or_else(|| anyhow!("manifest has no gaze_estimator entry"))?;
        let estimator = OnnxGazeEstimator::new(&runtime, &manifest, &models_dir, gaze_entry)
            .map_err(|e| anyhow!("loading gaze estimator failed: {e}"))?;
        Some(Box::new(estimator))
    } else {
        None
    };
    let quality = QualityConfig {
        min_face_ratio,
        min_luma: 25.0,
        max_clipped_fraction: 0.45,
        min_blur_variance: 10.0,
        ..QualityConfig::default()
    };
    Ok(WebcamVision::new(detector, gaze).with_quality_config(quality))
}

/// Resolves the display name for a camera index using nokhwa enumeration.
pub fn live_camera_name(index: u32) -> String {
    heimdall_vision::camera_nokhwa::list_cameras()
        .ok()
        .and_then(|list| {
            list.into_iter()
                .find(|entry| entry.starts_with(&format!("{index}:")))
                .and_then(|entry| entry.split_once(':').map(|(_, name)| name.trim().to_string()))
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_else(|| format!("camera {index}"))
}

/// Builds the exact Controller identity and calibration timing used by the live
/// pipeline, so profiles created by the CLI/runtime match desktop sessions.
pub fn live_controller_options(
    mut config: Config,
    paths: Paths,
    camera_name: String,
    accept_degraded_calibration: bool,
) -> ControllerOptions {
    if config.activation.arm_timeout_ms < 4_000 {
        config.activation.arm_timeout_ms = 4_000;
    }
    let camera_index = config.camera.index;
    let calibration_collect_ms = config.calibration.collect_ms;
    let calibration_settle_ms = config.calibration.settle_ms;
    let calibration_grid = config.calibration.grid();
    let mut options = ControllerOptions::new(config, paths);
    options.model_id = "yunet-2023mar+mobileone-s0-gaze".into();
    options.model_version = "2023mar".into();
    options.camera_id = format!("camera-{camera_index}");
    options.camera_name = camera_name;
    options.accept_degraded_calibration = accept_degraded_calibration;
    options.calibration_collect_ms = calibration_collect_ms;
    options.calibration_settle_ms = calibration_settle_ms;
    options.calibration_grid = calibration_grid;
    options
}

/// Builds the live controller with real camera, vision, pointer, display, and
/// foreground adapters.
pub fn build_live_controller(
    config: Config,
    paths: Paths,
    store: ProfileStore,
    accept_degraded_calibration: bool,
) -> Result<Controller> {
    let camera_index = config.camera.index;
    let camera_name = live_camera_name(camera_index);
    let options =
        live_controller_options(config, paths.clone(), camera_name, accept_degraded_calibration);
    let config = options.config.clone();
    let min_face_ratio = config.vision.min_face_ratio;
    let vision =
        build_webcam_vision(&paths, min_face_ratio, true).context("building live vision")?;
    let pointer = default_pointer_backend().map_err(|e| anyhow!("pointer backend: {e}"))?;
    let displays = default_display_provider();
    let foreground = default_foreground_monitor();
    let camera_cfg = config.camera.clone();
    let camera = NokhwaFrameSource::new(
        camera_cfg.index,
        camera_cfg.width,
        camera_cfg.height,
        camera_cfg.fps,
    );

    let deps = ControllerDeps {
        vision: Box::new(vision),
        pointer,
        displays,
        foreground,
        camera: Box::new(camera),
        store,
    };
    Controller::new(options, deps).map_err(|e| anyhow!("controller init failed: {e}"))
}

/// Derives the chord listener configuration from Heimdall's config.
pub fn listener_config_from_config(config: &Config) -> ListenerConfig {
    let base = ListenerConfig::new(
        config.effective_chord(),
        config.effective_secondary_chord(),
        config.hotkey.mode == HotkeyMode::Hold,
    );
    ListenerConfig {
        chord_window_ms: config.hotkey.chord_window_ms as u64,
        release_window_ms: config.hotkey.release_window_ms as u64,
        toggle_debounce_ms: config.hotkey.toggle_debounce_ms as u64,
        consume_win_release: config.hotkey.hide_start_menu_on_win_chord,
        ..base
    }
}

/// Starts the platform chord listener and returns it with its action receiver.
pub fn start_chord_listener(
    config: &Config,
) -> Result<(Box<dyn ChordListener>, Receiver<ChordAction>)> {
    let mut listener = default_chord_listener();
    let (tx, rx) = mpsc::channel();
    listener
        .start(listener_config_from_config(config), tx)
        .map_err(|e| anyhow!("starting hotkey listener failed: {e}"))?;
    Ok((listener, rx))
}

/// Reusable live-loop pump: chord listener + camera pumping + physical-mouse
/// preemption state. Can be driven against a controller owned by a caller
/// (e.g. the desktop app shares its Controller behind a mutex).
pub struct LivePump {
    listener: Option<Box<dyn ChordListener>>,
    chord_rx: Option<Receiver<ChordAction>>,
    last_modifier_mask: ModifierMask,
    last_injected: Option<Point>,
    last_preempt_ms: u64,
    enabled: bool,
}

impl LivePump {
    pub fn new() -> Self {
        Self {
            listener: None,
            chord_rx: None,
            last_modifier_mask: ModifierMask::empty(),
            last_injected: None,
            last_preempt_ms: 0,
            enabled: true,
        }
    }

    fn from_parts(
        listener: Option<Box<dyn ChordListener>>,
        chord_rx: Option<Receiver<ChordAction>>,
    ) -> Self {
        Self { listener, chord_rx, ..Self::new() }
    }

    /// Starts the platform chord listener from `config`, replacing any current
    /// listener.
    pub fn start_listener(&mut self, config: &Config) -> Result<()> {
        self.stop_listener();
        let (listener, rx) = start_chord_listener(config)?;
        self.listener = Some(listener);
        self.chord_rx = Some(rx);
        self.last_modifier_mask = ModifierMask::empty();
        Ok(())
    }

    pub fn restart_listener(&mut self, config: &Config) -> Result<()> {
        self.start_listener(config)
    }

    pub fn stop_listener(&mut self) {
        if let Some(listener) = &mut self.listener {
            listener.stop();
        }
        self.listener = None;
        self.chord_rx = None;
    }

    pub fn has_listener(&self) -> bool {
        self.listener.is_some()
    }

    /// Enables/disables pumping. While disabled, queued chord actions are
    /// drained and ignored and the listener is marked disarmed.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            if let Some(rx) = &self.chord_rx {
                while rx.try_recv().is_ok() {}
            }
            if let Some(listener) = &self.listener {
                listener.set_armed(false);
            }
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Drives the controller once: drains chord actions, updates modifier state,
    /// ticks timers, pumps up to two camera frames while armed, and handles
    /// physical-mouse preemption.
    pub fn step(&mut self, controller: &mut Controller, now_ms: u64) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        if !self.enabled {
            return events;
        }
        if let Some(rx) = &self.chord_rx {
            while let Ok(action) = rx.try_recv() {
                events.extend(controller.handle_chord_action(action, now_ms));
            }
        }
        if let Some(listener) = &self.listener {
            let mask = listener.physical_modifiers();
            if mask != self.last_modifier_mask {
                self.last_modifier_mask = mask;
                events.extend(controller.set_physical_modifiers(mask, now_ms));
            }
        }
        events.extend(controller.tick(now_ms));

        if controller.state().is_armed() {
            for _ in 0..2 {
                match controller.next_camera_frame() {
                    Ok(Some(frame)) => events.extend(controller.process_frame(frame)),
                    Ok(None) => break,
                    Err(err) => {
                        events.push(ControllerEvent::Error {
                            message: format!("camera error: {err}"),
                            ts_ms: now_ms,
                        });
                        events.extend(controller.notify_camera_unplugged(now_ms));
                        break;
                    }
                }
            }
        }

        // Physical-mouse preemption. Disabled while
        // `cursor.mouse_preempt_enabled` is false (the current testing
        // default): cursor readback on scaled displays drifts far past
        // `mouse_preempt_px` from the injected logical target, which fired
        // "mouse override" without any mouse movement.
        if controller.state() == SessionState::Tracking
            && controller.config().cursor.mouse_preempt_enabled
        {
            if let Some(actual) = controller.pointer_backend().cursor_pos() {
                if let Some(expected) = self.last_injected {
                    let dx = actual.x - expected.x;
                    let dy = actual.y - expected.y;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let threshold = controller.config().cursor.mouse_preempt_px;
                    if dist > threshold && now_ms.saturating_sub(self.last_preempt_ms) >= 100 {
                        self.last_preempt_ms = now_ms;
                        events.extend(controller.on_physical_mouse_moved(dist, now_ms));
                    }
                }
            }
        }

        for event in &events {
            match event {
                ControllerEvent::PointerMoved { target, .. } => {
                    self.last_injected = Some(Point::new(target.x, target.y));
                }
                ControllerEvent::Click { x, y, .. } => {
                    self.last_injected = Some(Point::new(*x, *y));
                }
                _ => {}
            }
        }

        if let Some(listener) = &self.listener {
            listener.set_armed(controller.state().is_armed());
        }
        events
    }
}

impl Default for LivePump {
    fn default() -> Self {
        Self::new()
    }
}

/// Drives the controller once via [`LivePump`].
pub struct LiveRuntime {
    controller: Controller,
    pump: LivePump,
}

impl LiveRuntime {
    pub fn new(
        controller: Controller,
        listener: Option<Box<dyn ChordListener>>,
        chord_rx: Option<Receiver<ChordAction>>,
    ) -> Self {
        Self { controller, pump: LivePump::from_parts(listener, chord_rx) }
    }

    pub fn controller(&self) -> &Controller {
        &self.controller
    }

    pub fn controller_mut(&mut self) -> &mut Controller {
        &mut self.controller
    }

    pub fn step(&mut self, now_ms: u64) -> Vec<ControllerEvent> {
        self.pump.step(&mut self.controller, now_ms)
    }

    /// Runs the loop until abort, optional duration expires, or (with
    /// `once`) the first armed session disarms. Disarms cleanly on exit so the
    /// camera is closed.
    pub fn run(
        &mut self,
        options: &LiveOptions,
        abort: &AtomicBool,
        emit: &mut dyn FnMut(&[ControllerEvent]),
    ) -> Result<()> {
        let started = clock::now_ms();
        let deadline = options.duration_ms.map(|d| started.saturating_add(d));
        let mut ever_armed = self.controller.state().is_armed();

        if options.arm_on_start && self.controller.state() == SessionState::Disarmed {
            let action = if self.controller.config().hotkey.mode == HotkeyMode::Hold {
                ChordAction::HoldEngaged
            } else {
                ChordAction::Toggle
            };
            let events = self.controller.handle_chord_action(action, clock::now_ms());
            emit(&events);
            ever_armed = true;
        }

        while !abort.load(Ordering::Relaxed) {
            let now = clock::now_ms();
            if let Some(deadline) = deadline {
                if now >= deadline {
                    break;
                }
            }
            if options.stop_after_tracking && self.controller.state() == SessionState::Tracking {
                break;
            }
            let events = self.step(now);
            if !events.is_empty() {
                emit(&events);
            }
            let state = self.controller.state();
            if state.is_armed() {
                ever_armed = true;
            }
            if options.stop_after_tracking && state == SessionState::Tracking {
                break;
            }
            if options.once && ever_armed && state == SessionState::Disarmed {
                break;
            }
            let sleep_ms = if state.is_armed() { 8 } else { 15 };
            std::thread::sleep(Duration::from_millis(sleep_ms));
        }

        if self.controller.state().is_armed() {
            let events =
                self.controller.handle_chord_action(ChordAction::CancelKey, clock::now_ms());
            emit(&events);
        }
        self.pump.stop_listener();
        Ok(())
    }
}

impl Drop for LiveRuntime {
    fn drop(&mut self) {
        self.pump.stop_listener();
    }
}

/// Drives an already-started blink setup routine using the supplied camera and
/// vision processor. Always closes the camera before returning.
pub fn drive_blink_setup(
    controller: &mut Controller,
    camera: &mut dyn FrameSource,
    vision: &mut dyn VisionProcessor,
    abort: &AtomicBool,
    emit: &mut dyn FnMut(&[ControllerEvent]),
) -> Result<bool> {
    if controller.state().is_armed() {
        bail!("finish or disarm the active session before running blink setup");
    }
    let setup_events = controller.start_blink_setup(clock::now_ms(), BlinkSetupParams::default());
    emit(&setup_events);
    camera.open(controller.epoch()).map_err(|e| anyhow!("opening blink-setup camera: {e}"))?;

    let mut success = false;
    let mut result: Result<()> = Ok(());
    loop {
        if abort.load(Ordering::Relaxed) {
            break;
        }
        let frame = match camera.next_frame() {
            Ok(Some(frame)) => frame,
            Ok(None) => {
                result = Err(anyhow!("camera returned no frame during blink setup"));
                break;
            }
            Err(err) => {
                result = Err(anyhow!("camera error during blink setup: {err}"));
                break;
            }
        };
        let output = match vision.process(&frame) {
            Ok(output) => output,
            Err(err) => {
                result = Err(anyhow!("vision error during blink setup: {err}"));
                break;
            }
        };
        let events = controller.update_blink_setup(
            frame.ts_ms,
            output.blink.left,
            output.blink.right,
            output.face_present && output.blink.observed(),
        );
        for event in &events {
            match event {
                ControllerEvent::BlinkSetup(BlinkSetupEvent::Completed { .. }) => success = true,
                ControllerEvent::BlinkSetup(BlinkSetupEvent::Failed { .. }) => success = false,
                _ => {}
            }
        }
        if !events.is_empty() {
            emit(&events);
        }
        if controller.blink_setup_phase().is_none() {
            break;
        }
    }

    if abort.load(Ordering::Relaxed) || result.is_err() {
        controller.abort_blink_setup();
    }
    camera.close();
    result?;
    Ok(success)
}

/// Runs the live guided blink setup routine with its own short-lived webcam
/// session (camera is closed immediately afterwards).
pub fn run_blink_setup_live(
    controller: &mut Controller,
    paths: &Paths,
    abort: &AtomicBool,
    emit: &mut dyn FnMut(&[ControllerEvent]),
) -> Result<bool> {
    if controller.state().is_armed() {
        bail!("finish or disarm the active session before running blink setup");
    }
    let min_face_ratio = controller.config().vision.min_face_ratio;
    let mut vision =
        build_webcam_vision(paths, min_face_ratio, false).context("building blink setup vision")?;
    let camera_cfg = controller.config().camera.clone();
    let mut camera = NokhwaFrameSource::new(
        camera_cfg.index,
        camera_cfg.width,
        camera_cfg.height,
        camera_cfg.fps,
    );
    drive_blink_setup(controller, &mut camera, &mut vision, abort, emit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::ControllerDeps;
    use crate::profile_store::ProfileStore;
    use heimdall_config::Paths;
    use heimdall_core::session::SessionEpoch;
    use heimdall_platform::mock::{
        NullForegroundMonitor, PointerAction, RecordingPointerBackend, SingleDisplayProvider,
    };
    use heimdall_vision::scripted::{ScriptedSample, ScriptedVisionProcessor};
    use heimdall_vision::{
        EyeClosureSignal, Frame, FrameQuality, GazeSample, NoopFrameSource, SampleDropReason,
        VisionError, VisionOutput,
    };
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    struct TempPaths {
        root: PathBuf,
    }

    impl TempPaths {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "heimdall-live-{tag}-{}-{}",
                std::process::id(),
                clock::now_ms()
            ));
            std::fs::create_dir_all(&root).expect("temp root");
            Self { root }
        }

        fn paths(&self) -> Paths {
            Paths::from_root(self.root.clone())
        }
    }

    impl Drop for TempPaths {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    struct FakeCamState {
        open: bool,
        open_count: u32,
        close_count: u32,
        epoch: SessionEpoch,
        index: u64,
        now_ms: u64,
        fail: bool,
    }

    #[derive(Clone)]
    struct FakeCamHandle(Arc<Mutex<FakeCamState>>);

    impl FakeCamHandle {
        fn set_now(&self, ts: u64) {
            if let Ok(mut state) = self.0.lock() {
                state.now_ms = ts;
            }
        }
        fn set_fail(&self, fail: bool) {
            if let Ok(mut state) = self.0.lock() {
                state.fail = fail;
            }
        }
        fn is_open(&self) -> bool {
            self.0.lock().map(|s| s.open).unwrap_or(false)
        }
        fn counts(&self) -> (u32, u32) {
            self.0.lock().map(|s| (s.open_count, s.close_count)).unwrap_or((0, 0))
        }
    }

    struct FakeCamera {
        state: Arc<Mutex<FakeCamState>>,
    }

    impl FakeCamera {
        fn new() -> (Self, FakeCamHandle) {
            let state = Arc::new(Mutex::new(FakeCamState {
                open: false,
                open_count: 0,
                close_count: 0,
                epoch: SessionEpoch::initial(),
                index: 0,
                now_ms: 0,
                fail: false,
            }));
            (Self { state: state.clone() }, FakeCamHandle(state))
        }
    }

    impl FrameSource for FakeCamera {
        fn open(&mut self, epoch: SessionEpoch) -> Result<(), VisionError> {
            let mut state =
                self.state.lock().map_err(|_| VisionError::Camera("poisoned".into()))?;
            state.open = true;
            state.open_count += 1;
            state.epoch = epoch;
            state.index = 0;
            Ok(())
        }

        fn close(&mut self) {
            if let Ok(mut state) = self.state.lock() {
                if state.open {
                    state.close_count += 1;
                }
                state.open = false;
            }
        }

        fn is_open(&self) -> bool {
            self.state.lock().map(|s| s.open).unwrap_or(false)
        }

        fn next_frame(&mut self) -> Result<Option<Frame>, VisionError> {
            let mut state =
                self.state.lock().map_err(|_| VisionError::Camera("poisoned".into()))?;
            if !state.open {
                return Ok(None);
            }
            if state.fail {
                return Err(VisionError::Camera("simulated unplug".into()));
            }
            let index = state.index;
            state.index += 1;
            Ok(Some(Frame::empty(state.epoch, index, state.now_ms, 4, 4)))
        }

        fn description(&self) -> String {
            "fake-camera".into()
        }
    }

    fn test_controller(
        paths: &Paths,
        vision: Box<dyn VisionProcessor>,
        pointer: Box<dyn heimdall_platform::PointerBackend>,
        camera: Box<dyn FrameSource>,
    ) -> Controller {
        test_controller_with(paths, vision, pointer, camera, Config::default())
    }

    fn test_controller_with(
        paths: &Paths,
        vision: Box<dyn VisionProcessor>,
        pointer: Box<dyn heimdall_platform::PointerBackend>,
        camera: Box<dyn FrameSource>,
        config: Config,
    ) -> Controller {
        let options = ControllerOptions::new(config, paths.clone());
        let deps = ControllerDeps {
            vision,
            pointer,
            displays: Box::new(SingleDisplayProvider::default()),
            foreground: Box::new(NullForegroundMonitor),
            camera,
            store: ProfileStore::new(paths.clone()),
        };
        Controller::new(options, deps).expect("controller")
    }

    fn gaze_sample(epoch: SessionEpoch, u: f32, v: f32) -> ScriptedSample {
        let sample = GazeSample {
            epoch,
            frame_index: 0,
            ts_ms: 0,
            features: crate::sim::encode_features(u, v),
            confidence: 0.95,
        };
        ScriptedSample::with_sample(sample, EyeClosureSignal::both(0.0))
    }

    #[test]
    fn camera_opens_on_arm_and_closes_on_cancel() {
        let tmp = TempPaths::new("camera");
        let paths = tmp.paths();
        let (camera, handle) = FakeCamera::new();
        let (vision, _vh) = ScriptedVisionProcessor::new("scripted", ScriptedSample::no_face());
        let pointer = RecordingPointerBackend::new();
        let controller =
            test_controller(&paths, Box::new(vision), Box::new(pointer), Box::new(camera));
        let (tx, rx) = mpsc::channel();
        let mut runtime = LiveRuntime::new(controller, None, Some(rx));

        let now = 1_000_000u64;
        tx.send(ChordAction::Toggle).unwrap();
        runtime.step(now);
        assert_eq!(runtime.controller().state(), SessionState::Arming);
        assert!(handle.is_open());
        let (open_count, _) = handle.counts();
        assert_eq!(open_count, 1);

        tx.send(ChordAction::CancelKey).unwrap();
        runtime.step(now + 50);
        assert_eq!(runtime.controller().state(), SessionState::Disarmed);
        assert!(!handle.is_open());
        let (_, close_count) = handle.counts();
        assert!(close_count >= 1);
    }

    #[test]
    fn camera_error_disarms_and_closes_camera() {
        let tmp = TempPaths::new("camera-fail");
        let paths = tmp.paths();
        let (camera, handle) = FakeCamera::new();
        let (vision, _vh) = ScriptedVisionProcessor::new("scripted", ScriptedSample::no_face());
        let pointer = RecordingPointerBackend::new();
        let controller =
            test_controller(&paths, Box::new(vision), Box::new(pointer), Box::new(camera));
        let (tx, rx) = mpsc::channel();
        let mut runtime = LiveRuntime::new(controller, None, Some(rx));

        let now = 2_000_000u64;
        tx.send(ChordAction::Toggle).unwrap();
        handle.set_now(now);
        runtime.step(now);
        assert!(handle.is_open());
        handle.set_fail(true);
        handle.set_now(now + 33);
        let events = runtime.step(now + 33);
        assert_eq!(runtime.controller().state(), SessionState::Disarmed);
        assert!(!handle.is_open());
        assert!(events.iter().any(|e| matches!(e, ControllerEvent::Error { .. })));
    }

    #[test]
    fn live_loop_reaches_tracking_clicks_and_cancel_disarms() {
        let tmp = TempPaths::new("loop");
        let paths = tmp.paths();
        let (camera, handle) = FakeCamera::new();
        let (vision, vision_handle) =
            ScriptedVisionProcessor::new("scripted", ScriptedSample::no_face());
        let pointer = RecordingPointerBackend::new();
        let pointer_handle = pointer.clone();
        let controller =
            test_controller(&paths, Box::new(vision), Box::new(pointer), Box::new(camera));
        let (tx, rx) = mpsc::channel();
        let mut runtime = LiveRuntime::new(controller, None, Some(rx));

        let mut now = 3_000_000u64;
        handle.set_now(now);
        tx.send(ChordAction::Toggle).unwrap();
        runtime.step(now);

        let mut tracking_reached = false;
        let mut clicked = false;
        let mut state_log: Vec<SessionState> = Vec::new();
        let mut last_cal_event: Option<ControllerEvent> = None;
        for _ in 0..2500 {
            now += 33;
            handle.set_now(now);
            let state = runtime.controller().state();
            if state_log.last().copied() != Some(state) {
                state_log.push(state);
            }
            let epoch = runtime.controller().epoch();
            let sample = match state {
                SessionState::Arming => ScriptedSample::face_only(),
                SessionState::Calibrating => runtime
                    .controller()
                    .calibration_target()
                    .map(|(u, v)| gaze_sample(epoch, u, v))
                    .unwrap_or_else(ScriptedSample::face_only),
                SessionState::Tracking => {
                    tracking_reached = true;
                    gaze_sample(epoch, 0.5, 0.5)
                }
                SessionState::Paused => ScriptedSample::face_only(),
                _ => ScriptedSample::no_face(),
            };
            vision_handle.set(sample);
            let events = runtime.step(now);
            for event in &events {
                match event {
                    ControllerEvent::Calibration(_) | ControllerEvent::Error { .. } => {
                        last_cal_event = Some(event.clone());
                    }
                    _ => {}
                }
            }
            if pointer_handle.actions().iter().any(|a| matches!(a, PointerAction::Click { .. })) {
                clicked = true;
                break;
            }
        }
        assert!(
            tracking_reached,
            "live loop never reached Tracking (final={:?}, states={:?}, cal_phase={:?}, target={:?}, last_cal={:?})",
            runtime.controller().state(),
            state_log,
            runtime.controller().calibration_phase(),
            runtime.controller().calibration_target(),
            last_cal_event,
        );
        assert!(clicked, "live loop never produced a click");

        tx.send(ChordAction::CancelKey).unwrap();
        now += 33;
        handle.set_now(now);
        runtime.step(now);
        assert_eq!(runtime.controller().state(), SessionState::Disarmed);
        assert!(!handle.is_open());
    }

    struct AutoCamera {
        epoch: SessionEpoch,
        open: bool,
        next_ts: u64,
        index: u64,
    }

    impl AutoCamera {
        fn new() -> Self {
            Self { epoch: SessionEpoch::initial(), open: false, next_ts: clock::now_ms(), index: 0 }
        }
    }

    impl FrameSource for AutoCamera {
        fn open(&mut self, epoch: SessionEpoch) -> Result<(), VisionError> {
            self.epoch = epoch;
            self.open = true;
            self.next_ts = clock::now_ms();
            self.index = 0;
            Ok(())
        }
        fn close(&mut self) {
            self.open = false;
        }
        fn is_open(&self) -> bool {
            self.open
        }
        fn next_frame(&mut self) -> Result<Option<Frame>, VisionError> {
            if !self.open {
                return Ok(None);
            }
            self.next_ts += 33;
            let index = self.index;
            self.index += 1;
            Ok(Some(Frame::empty(self.epoch, index, self.next_ts, 4, 4)))
        }
        fn description(&self) -> String {
            "auto-camera".into()
        }
    }

    struct BlinkSequenceVision {
        first_ts: Option<u64>,
    }

    impl BlinkSequenceVision {
        fn new() -> Self {
            Self { first_ts: None }
        }
    }

    fn blink_sequence(t: u64) -> (f32, f32, bool) {
        if t < 5_000 {
            return (0.0, 0.0, false);
        }
        let long_trials = [(5_500u64, 6_100u64), (7_100, 7_700), (8_700, 9_300)];
        for (start, end) in long_trials {
            if t >= start && t < end {
                return (1.0, 1.0, true);
            }
        }
        let winks = [(10_200u64, 10_600u64), (11_400, 11_800), (12_600, 13_000)];
        for (start, end) in winks {
            if t >= start && t < end {
                return (1.0, 0.0, false);
            }
        }
        (0.0, 0.0, false)
    }

    impl VisionProcessor for BlinkSequenceVision {
        fn process(&mut self, frame: &Frame) -> Result<VisionOutput, VisionError> {
            let base = *self.first_ts.get_or_insert(frame.ts_ms);
            let t = frame.ts_ms.saturating_sub(base);
            let (left, right, both_closed) = blink_sequence(t);
            let mut quality = FrameQuality::ok();
            quality.eyes_closed = both_closed;
            Ok(VisionOutput {
                epoch: frame.epoch,
                frame_index: frame.index,
                ts_ms: frame.ts_ms,
                face_present: true,
                sample: None,
                blink: EyeClosureSignal { left: Some(left), right: Some(right) },
                quality,
                drop_reason: if both_closed { Some(SampleDropReason::EyesClosed) } else { None },
                confidence: 0.9,
            })
        }
        fn name(&self) -> String {
            "blink-sequence".into()
        }
    }

    #[test]
    fn blink_setup_driver_runs_and_closes_camera() {
        let tmp = TempPaths::new("blink-setup");
        let paths = tmp.paths();
        let (dummy_vision, _vh) = ScriptedVisionProcessor::new("dummy", ScriptedSample::no_face());
        let pointer = RecordingPointerBackend::new();
        let mut controller = test_controller(
            &paths,
            Box::new(dummy_vision),
            Box::new(pointer),
            Box::new(NoopFrameSource::new()),
        );
        let mut camera = AutoCamera::new();
        let mut vision = BlinkSequenceVision::new();
        let abort = AtomicBool::new(false);
        let mut emit = |_events: &[ControllerEvent]| {};
        let ok = drive_blink_setup(&mut controller, &mut camera, &mut vision, &abort, &mut emit)
            .expect("blink setup");
        assert!(ok, "blink setup did not complete successfully");
        assert!(!camera.is_open(), "blink-setup camera must close after the routine");
        assert!(controller.intent_profile().is_some());
        assert!(controller.blink_setup_phase().is_none());
    }

    #[test]
    fn live_pump_drains_queued_actions_while_disabled_and_resumes() {
        let tmp = TempPaths::new("pump-disabled");
        let paths = tmp.paths();
        let (camera, _handle) = FakeCamera::new();
        let (vision, _vh) = ScriptedVisionProcessor::new("scripted", ScriptedSample::no_face());
        let pointer = RecordingPointerBackend::new();
        let mut controller =
            test_controller(&paths, Box::new(vision), Box::new(pointer), Box::new(camera));
        let (tx, rx) = mpsc::channel();
        let mut pump = LivePump::from_parts(None, Some(rx));
        pump.set_enabled(false);
        tx.send(ChordAction::Toggle).unwrap();
        assert!(pump.step(&mut controller, 1_000).is_empty());
        assert_eq!(controller.state(), SessionState::Disarmed);
        pump.set_enabled(false);
        assert!(pump.step(&mut controller, 1_020).is_empty());
        assert_eq!(controller.state(), SessionState::Disarmed);

        pump.set_enabled(true);
        tx.send(ChordAction::Toggle).unwrap();
        let _ = pump.step(&mut controller, 1_040);
        assert!(controller.state().is_armed());
    }

    #[test]
    fn live_controller_options_match_live_identity_and_timing() {
        let tmp = TempPaths::new("options");
        let paths = tmp.paths();
        let options = live_controller_options(Config::default(), paths, "Test Cam".into(), false);
        assert_eq!(options.model_id, "yunet-2023mar+mobileone-s0-gaze");
        assert_eq!(options.model_version, "2023mar");
        assert_eq!(options.camera_id, "camera-0");
        assert_eq!(options.camera_name, "Test Cam");
        assert_eq!(options.calibration_settle_ms, 900);
        assert_eq!(options.calibration_collect_ms, 2000);
        assert_eq!(options.calibration_grid.cols, 5);
        assert_eq!(options.calibration_grid.rows, 5);
        assert!((options.calibration_grid.margin - 0.08).abs() < 1e-6);
        assert_eq!(options.config.activation.arm_timeout_ms, 4_000);
        assert!(!options.accept_degraded_calibration);
    }

    /// Pointer whose cursor readback sits far away from any injected target —
    /// models the scaled-display (DPI) drift that used to fire "mouse
    /// override" without any mouse movement.
    struct DriftPointer;

    impl heimdall_platform::PointerBackend for DriftPointer {
        fn move_pointer(
            &mut self,
            _x: f32,
            _y: f32,
        ) -> Result<(), heimdall_platform::PlatformError> {
            Ok(())
        }
        fn click(
            &mut self,
            _button: heimdall_core::intent::ClickButton,
        ) -> Result<(), heimdall_platform::PlatformError> {
            Ok(())
        }
        fn cursor_pos(&self) -> Option<heimdall_core::tracker::Point> {
            Some(heimdall_core::tracker::Point::new(5000.0, 5000.0))
        }
        fn name(&self) -> &str {
            "drift-pointer"
        }
    }

    /// Runs the pump until Tracking with a fixed gaze sample, returning the
    /// events observed while tracking.
    fn pump_until_tracking_events(
        mut config: Config,
        pointer: Box<dyn heimdall_platform::PointerBackend>,
    ) -> Vec<ControllerEvent> {
        // These tests exercise pointer preemption, not calibration density:
        // use the small fast grid so the virtual clock budget still suffices.
        config.calibration = heimdall_config::CalibrationSettings {
            grid_cols: 3,
            grid_rows: 3,
            grid_margin: 0.1,
            settle_ms: 300,
            collect_ms: 900,
        };
        let tmp = TempPaths::new("preempt");
        let paths = tmp.paths();
        let (camera, handle) = FakeCamera::new();
        let (vision, vision_handle) =
            ScriptedVisionProcessor::new("scripted", ScriptedSample::no_face());
        let mut controller =
            test_controller_with(&paths, Box::new(vision), pointer, Box::new(camera), config);
        let (_tx, rx) = mpsc::channel();
        let mut pump = LivePump::from_parts(None, Some(rx));

        let mut now = 4_000_000u64;
        handle.set_now(now);
        controller.handle_chord_action(ChordAction::Toggle, now);

        let mut events = Vec::new();
        for _ in 0..2500 {
            now += 33;
            handle.set_now(now);
            let state = controller.state();
            let epoch = controller.epoch();
            let sample = match state {
                SessionState::Arming => ScriptedSample::face_only(),
                SessionState::Calibrating => controller
                    .calibration_target()
                    .map(|(u, v)| gaze_sample(epoch, u, v))
                    .unwrap_or_else(ScriptedSample::face_only),
                SessionState::Tracking => gaze_sample(epoch, 0.5, 0.5),
                SessionState::Paused => ScriptedSample::face_only(),
                _ => ScriptedSample::no_face(),
            };
            vision_handle.set(sample);
            let step_events = pump.step(&mut controller, now);
            if state == SessionState::Tracking {
                events.extend(step_events);
            }
            if controller.state() == SessionState::Tracking {
                // Collect a few extra tracking steps so the readback would
                // have had multiple chances to fire the override.
                for _ in 0..10 {
                    now += 33;
                    handle.set_now(now);
                    vision_handle.set(gaze_sample(controller.epoch(), 0.5, 0.5));
                    events.extend(pump.step(&mut controller, now));
                }
                break;
            }
        }
        assert_eq!(controller.state(), SessionState::Tracking, "never reached tracking");
        events
    }

    #[test]
    fn mouse_preempt_disabled_by_default_ignores_cursor_drift() {
        let events = pump_until_tracking_events(Config::default(), Box::new(DriftPointer));
        assert!(
            !events.iter().any(|e| matches!(e, ControllerEvent::MouseOverride { .. })),
            "mouse override fired with preemption disabled: {events:?}"
        );
    }

    #[test]
    fn mouse_preempt_enabled_fires_on_cursor_drift() {
        let mut config = Config::default();
        config.cursor.mouse_preempt_enabled = true;
        let events = pump_until_tracking_events(config, Box::new(DriftPointer));
        assert!(
            events.iter().any(|e| matches!(e, ControllerEvent::MouseOverride { .. })),
            "mouse override did not fire with preemption enabled: {events:?}"
        );
    }
}
