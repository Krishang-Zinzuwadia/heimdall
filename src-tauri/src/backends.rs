//! Switchable demo/live backend adapters for the desktop shell.

use heimdall_core::intent::ClickButton;
use heimdall_core::tracker::Point;
use heimdall_platform::mock::{
    NullForegroundMonitor, RecordingPointerBackend, SingleDisplayProvider,
};
use heimdall_platform::{
    DisplayInfo, DisplayProvider, ForegroundMonitor, PlatformError, PointerBackend,
};
use heimdall_vision::scripted::ScriptedVisionProcessor;
use heimdall_vision::{
    EyeDiagnostics, Frame, FrameSource, VisionError, VisionOutput, VisionProcessor,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub type ModeFlag = Arc<AtomicBool>;

fn demo_active(mode: &ModeFlag) -> bool {
    mode.load(Ordering::SeqCst)
}

pub struct DesktopVision {
    live: Option<Box<dyn VisionProcessor>>,
    live_error: Option<String>,
    scripted: ScriptedVisionProcessor,
    demo_mode: ModeFlag,
}

impl DesktopVision {
    pub fn new(
        live: Option<Box<dyn VisionProcessor>>,
        live_error: Option<String>,
        scripted: ScriptedVisionProcessor,
        demo_mode: ModeFlag,
    ) -> Self {
        Self { live, live_error, scripted, demo_mode }
    }
}

impl VisionProcessor for DesktopVision {
    fn process(&mut self, frame: &Frame) -> Result<VisionOutput, VisionError> {
        if demo_active(&self.demo_mode) {
            return self.scripted.process(frame);
        }
        match &mut self.live {
            Some(live) => live.process(frame),
            None => Err(VisionError::Unsupported(
                self.live_error.clone().unwrap_or_else(|| "live vision is unavailable".into()),
            )),
        }
    }

    fn name(&self) -> String {
        if demo_active(&self.demo_mode) {
            return self.scripted.name();
        }
        match &self.live {
            Some(live) => live.name(),
            None => "live-unavailable".into(),
        }
    }

    fn set_calibration_mode(&mut self, enabled: bool) {
        if let Some(live) = &mut self.live {
            live.set_calibration_mode(enabled);
        }
    }

    fn eye_diagnostics(&self) -> Option<(EyeDiagnostics, EyeDiagnostics)> {
        if demo_active(&self.demo_mode) {
            return None;
        }
        self.live.as_ref().and_then(|live| live.eye_diagnostics())
    }
}

pub struct DesktopCamera {
    live: Box<dyn FrameSource>,
    demo_mode: ModeFlag,
    demo_open: bool,
}

impl DesktopCamera {
    pub fn new(live: Box<dyn FrameSource>, demo_mode: ModeFlag) -> Self {
        Self { live, demo_mode, demo_open: false }
    }
}

impl FrameSource for DesktopCamera {
    fn open(&mut self, epoch: heimdall_core::session::SessionEpoch) -> Result<(), VisionError> {
        if demo_active(&self.demo_mode) {
            self.demo_open = true;
            Ok(())
        } else {
            self.live.open(epoch)
        }
    }

    fn close(&mut self) {
        if demo_active(&self.demo_mode) {
            self.demo_open = false;
        } else {
            self.live.close();
        }
    }

    fn is_open(&self) -> bool {
        if demo_active(&self.demo_mode) {
            self.demo_open
        } else {
            self.live.is_open()
        }
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, VisionError> {
        if demo_active(&self.demo_mode) {
            Ok(None)
        } else {
            self.live.next_frame()
        }
    }

    fn description(&self) -> String {
        if demo_active(&self.demo_mode) {
            "demo-scripted".into()
        } else {
            self.live.description()
        }
    }
}

pub struct DesktopPointer {
    live: Option<Box<dyn PointerBackend>>,
    live_error: Option<String>,
    recording: RecordingPointerBackend,
    demo_mode: ModeFlag,
}

impl DesktopPointer {
    pub fn new(
        live: Option<Box<dyn PointerBackend>>,
        live_error: Option<String>,
        recording: RecordingPointerBackend,
        demo_mode: ModeFlag,
    ) -> Self {
        Self { live, live_error, recording, demo_mode }
    }

    fn live_backend(&mut self) -> Result<&mut Box<dyn PointerBackend>, PlatformError> {
        self.live.as_mut().ok_or_else(|| {
            PlatformError::Unsupported(
                self.live_error.clone().unwrap_or_else(|| "live pointer is unavailable".into()),
            )
        })
    }
}

impl PointerBackend for DesktopPointer {
    fn move_pointer(&mut self, x: f32, y: f32) -> Result<(), PlatformError> {
        if demo_active(&self.demo_mode) {
            self.recording.move_pointer(x, y)
        } else {
            self.live_backend()?.move_pointer(x, y)
        }
    }

    fn click(&mut self, button: ClickButton) -> Result<(), PlatformError> {
        if demo_active(&self.demo_mode) {
            self.recording.click(button)
        } else {
            self.live_backend()?.click(button)
        }
    }

    fn cursor_pos(&self) -> Option<Point> {
        if demo_active(&self.demo_mode) {
            self.recording.cursor_pos()
        } else {
            self.live.as_ref().and_then(|live| live.cursor_pos())
        }
    }

    fn name(&self) -> &str {
        if demo_active(&self.demo_mode) {
            self.recording.name()
        } else {
            self.live.as_ref().map(|live| live.name()).unwrap_or("live-unavailable")
        }
    }
}

pub struct DesktopDisplays {
    live: Box<dyn DisplayProvider>,
    demo: SingleDisplayProvider,
    demo_mode: ModeFlag,
}

impl DesktopDisplays {
    pub fn new(
        live: Box<dyn DisplayProvider>,
        demo: SingleDisplayProvider,
        demo_mode: ModeFlag,
    ) -> Self {
        Self { live, demo, demo_mode }
    }
}

impl DisplayProvider for DesktopDisplays {
    fn displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        if demo_active(&self.demo_mode) {
            self.demo.displays()
        } else {
            self.live.displays()
        }
    }
}

pub struct DesktopForeground {
    live: Box<dyn ForegroundMonitor>,
    demo: NullForegroundMonitor,
    demo_mode: ModeFlag,
}

impl DesktopForeground {
    pub fn new(live: Box<dyn ForegroundMonitor>, demo_mode: ModeFlag) -> Self {
        Self { live, demo: NullForegroundMonitor, demo_mode }
    }
}

impl ForegroundMonitor for DesktopForeground {
    fn poll_foreground_changed(&mut self) -> bool {
        if demo_active(&self.demo_mode) {
            self.demo.poll_foreground_changed()
        } else {
            self.live.poll_foreground_changed()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use heimdall_core::session::SessionEpoch;
    use heimdall_vision::scripted::ScriptedSample;
    use std::sync::Mutex;

    struct FakeVision {
        name: String,
    }

    impl VisionProcessor for FakeVision {
        fn process(&mut self, frame: &Frame) -> Result<VisionOutput, VisionError> {
            Ok(VisionOutput {
                epoch: frame.epoch,
                frame_index: frame.index,
                ts_ms: frame.ts_ms,
                face_present: false,
                sample: None,
                blink: Default::default(),
                quality: Default::default(),
                drop_reason: None,
                confidence: 0.0,
            })
        }

        fn name(&self) -> String {
            self.name.clone()
        }
    }

    #[derive(Default)]
    struct CameraLog {
        opens: usize,
        closes: usize,
        open: bool,
    }

    struct FakeCamera {
        log: Arc<Mutex<CameraLog>>,
    }

    impl FrameSource for FakeCamera {
        fn open(&mut self, _epoch: SessionEpoch) -> Result<(), VisionError> {
            let mut log = self.log.lock().unwrap();
            log.opens += 1;
            log.open = true;
            Ok(())
        }

        fn close(&mut self) {
            let mut log = self.log.lock().unwrap();
            log.closes += 1;
            log.open = false;
        }

        fn is_open(&self) -> bool {
            self.log.lock().unwrap().open
        }

        fn next_frame(&mut self) -> Result<Option<Frame>, VisionError> {
            Ok(Some(Frame::empty(SessionEpoch::initial(), 0, 0, 2, 2)))
        }

        fn description(&self) -> String {
            "fake-live-camera".into()
        }
    }

    fn frame() -> Frame {
        Frame::empty(SessionEpoch::initial(), 1, 2, 2, 2)
    }

    #[test]
    fn vision_routes_demo_and_live_and_reports_unavailable() {
        let mode = Arc::new(AtomicBool::new(true));
        let (scripted, _handle) =
            ScriptedVisionProcessor::new("scripted-demo", ScriptedSample::no_face());
        let mut vision = DesktopVision::new(
            Some(Box::new(FakeVision { name: "live-vision".into() })),
            None,
            scripted,
            mode.clone(),
        );
        assert_eq!(vision.name(), "scripted-demo");
        assert!(vision.process(&frame()).is_ok());
        mode.store(false, Ordering::SeqCst);
        assert_eq!(vision.name(), "live-vision");

        let mut missing = DesktopVision::new(
            None,
            Some("camera init failed".into()),
            {
                let (s, _h) = ScriptedVisionProcessor::new("scripted", ScriptedSample::no_face());
                s
            },
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(missing.name(), "live-unavailable");
        let err = missing.process(&frame()).unwrap_err();
        assert!(matches!(err, VisionError::Unsupported(_)));
    }

    #[test]
    fn camera_demo_mode_never_touches_live_camera() {
        let mode = Arc::new(AtomicBool::new(true));
        let log = Arc::new(Mutex::new(CameraLog::default()));
        let mut camera =
            DesktopCamera::new(Box::new(FakeCamera { log: log.clone() }), mode.clone());
        camera.open(SessionEpoch::initial()).unwrap();
        assert!(camera.is_open());
        assert!(camera.next_frame().unwrap().is_none());
        assert_eq!(log.lock().unwrap().opens, 0);
        camera.close();
        assert!(!camera.is_open());
        assert_eq!(log.lock().unwrap().closes, 0);

        mode.store(false, Ordering::SeqCst);
        camera.open(SessionEpoch::initial()).unwrap();
        assert_eq!(log.lock().unwrap().opens, 1);
        assert!(camera.next_frame().unwrap().is_some());
        camera.close();
        assert_eq!(log.lock().unwrap().closes, 1);
        assert_eq!(camera.description(), "fake-live-camera");
    }

    #[test]
    fn pointer_routes_between_recording_and_live() {
        let mode = Arc::new(AtomicBool::new(true));
        let recording = RecordingPointerBackend::new();
        let live_recording = RecordingPointerBackend::new();
        let mut pointer = DesktopPointer::new(
            Some(Box::new(live_recording.clone())),
            None,
            recording.clone(),
            mode.clone(),
        );
        pointer.move_pointer(10.0, 20.0).unwrap();
        assert_eq!(recording.actions().len(), 1);
        assert!(live_recording.actions().is_empty());

        mode.store(false, Ordering::SeqCst);
        pointer.move_pointer(30.0, 40.0).unwrap();
        pointer.click(ClickButton::Left).unwrap();
        assert_eq!(recording.actions().len(), 1);
        assert_eq!(live_recording.click_count(), 1);

        let mut missing = DesktopPointer::new(
            None,
            Some("no injector".into()),
            RecordingPointerBackend::new(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(matches!(missing.move_pointer(1.0, 1.0), Err(PlatformError::Unsupported(_))));
    }
}
