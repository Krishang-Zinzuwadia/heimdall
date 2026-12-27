//! Platform adapter tests: mock/recording backends, display/foreground
//! no-ops, factory wiring, and Windows-specific constants.

use heimdall_core::chord::Chord;
use heimdall_core::chord_detector::ChordAction;
use heimdall_core::intent::ClickButton;
use heimdall_core::tracker::Point;
use heimdall_platform::mock::{
    NullChordListener, NullForegroundMonitor, PointerAction, RecordingPointerBackend,
    SingleDisplayProvider, UnsupportedPointerBackend,
};
use heimdall_platform::{
    default_chord_listener, default_display_provider, default_foreground_monitor, is_wayland,
    ChordListener, DisplayProvider, ForegroundMonitor, ListenerConfig, PlatformError,
    PointerBackend,
};

#[test]
fn recording_pointer_backend_records_moves_and_clicks() {
    let mut backend = RecordingPointerBackend::new();
    let handle = backend.clone();
    assert_eq!(backend.cursor_pos(), None);
    assert_eq!(backend.name(), "recording");

    backend.move_pointer(100.0, 200.0).unwrap();
    assert_eq!(backend.cursor_pos(), Some(Point::new(100.0, 200.0)));
    backend.click(ClickButton::Left).unwrap();
    backend.move_pointer(300.0, 400.0).unwrap();
    backend.click(ClickButton::Right).unwrap();

    assert_eq!(handle.click_count(), 2);
    let actions = handle.take_actions();
    assert_eq!(
        actions,
        vec![
            PointerAction::Move { x: 100.0, y: 200.0 },
            PointerAction::Click { button: ClickButton::Left, x: Some(100.0), y: Some(200.0) },
            PointerAction::Move { x: 300.0, y: 400.0 },
            PointerAction::Click { button: ClickButton::Right, x: Some(300.0), y: Some(400.0) },
        ]
    );
    // take_actions empties the log; the cloned handle still shares state.
    assert!(handle.take_actions().is_empty());
    assert_eq!(backend.cursor_pos(), Some(Point::new(300.0, 400.0)));
}

#[test]
fn recording_pointer_backend_fail_next_is_one_shot() {
    let mut backend = RecordingPointerBackend::new();
    backend.set_fail_next(true);
    let err = backend.move_pointer(1.0, 2.0).unwrap_err();
    assert!(matches!(err, PlatformError::Os(_)));
    assert_eq!(backend.cursor_pos(), None);
    // The failure was consumed; the next action succeeds.
    backend.move_pointer(5.0, 6.0).unwrap();
    assert_eq!(backend.cursor_pos(), Some(Point::new(5.0, 6.0)));

    backend.set_fail_next(true);
    assert!(matches!(backend.click(ClickButton::Left), Err(PlatformError::Os(_))));
    assert_eq!(backend.click_count(), 0);
    backend.click(ClickButton::Left).unwrap();
    assert_eq!(backend.click_count(), 1);
}

#[test]
fn unsupported_pointer_backend_reports_unsupported() {
    let mut backend = UnsupportedPointerBackend;
    assert!(matches!(backend.move_pointer(1.0, 1.0), Err(PlatformError::Unsupported(_))));
    assert!(matches!(backend.click(ClickButton::Left), Err(PlatformError::Unsupported(_))));
    assert_eq!(backend.cursor_pos(), None);
    assert_eq!(backend.name(), "unsupported");
}

#[test]
fn null_chord_listener_and_foreground_monitor() {
    let mut listener = NullChordListener::default();
    let (tx, _rx) = std::sync::mpsc::channel::<ChordAction>();
    let config = ListenerConfig::new(Chord::parse("Ctrl+Win").unwrap(), None, false);
    listener.start(config, tx).unwrap();
    listener.set_armed(true);
    assert!(listener.physical_modifiers().is_empty());
    listener.stop();

    let mut foreground = NullForegroundMonitor;
    assert!(!foreground.poll_foreground_changed());
}

#[test]
fn single_display_provider_has_primary_1920x1080() {
    let provider = SingleDisplayProvider::default();
    let displays = provider.displays().unwrap();
    assert_eq!(displays.len(), 1);
    let display = &displays[0];
    assert_eq!(display.id, 0);
    assert_eq!(display.rect.x, 0.0);
    assert_eq!(display.rect.y, 0.0);
    assert_eq!(display.rect.w, 1920.0);
    assert_eq!(display.rect.h, 1080.0);
    assert_eq!(display.scale, 1.0);
}

#[test]
fn default_factories_wire_platform_backends() {
    let mut listener = default_chord_listener();
    // Construction only: never start a global hook in tests.
    let _ = listener.physical_modifiers();
    listener.set_armed(false);
    listener.stop();

    let mut foreground = default_foreground_monitor();
    let _ = foreground.poll_foreground_changed();

    let display_provider = default_display_provider();
    if cfg!(windows) {
        // 2D desktop should always report at least one display.
        let displays = display_provider.displays().expect("Windows display enumeration");
        assert!(!displays.is_empty());
    } else {
        let _ = display_provider.displays();
    }

    #[cfg(windows)]
    {
        let mut pointer =
            heimdall_platform::default_pointer_backend().expect("Windows pointer backend");
        assert_eq!(pointer.name(), "windows-sendinput");
        // Never inject input in tests; only query the current cursor position.
        let _ = pointer.cursor_pos();
    }

    if cfg!(windows) {
        assert!(!is_wayland());
    }
}

#[cfg(windows)]
#[test]
fn windows_own_input_tag_constant() {
    assert_eq!(heimdall_platform::windows::injector::OWN_INPUT_TAG, 0x4845_494D);
}
