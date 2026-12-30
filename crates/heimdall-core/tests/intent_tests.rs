//! Blink taxonomy and intent-engine tests (dwell, long blink, wink, guards,
//! re-arm, cooldown, pause/resume, epoch handling).

use heimdall_core::blink::{BlinkEvent, BlinkInput, BlinkKind, BlinkThresholds, BlinkTracker, Eye};
use heimdall_core::intent::{
    BlinkIgnoreReason, ClickButton, DwellCancelReason, GestureKind, GuardDenial, IntentConfig,
    IntentEngine, IntentEvent, IntentGuards, IntentState, IntentTick, RightClickMode,
};
use heimdall_core::session::SessionEpoch;
use heimdall_core::tracker::{Point, PointerSource, PointerTarget};

const EPOCH: SessionEpoch = SessionEpoch(1);

fn tracker() -> BlinkTracker {
    BlinkTracker::new(BlinkThresholds::default())
}

fn blink_input(ts: u64, left: f32, right: f32) -> BlinkInput {
    BlinkInput { ts_ms: ts, left_score: Some(left), right_score: Some(right), observed: true }
}

fn frames(
    tracker: &mut BlinkTracker,
    ts: &mut u64,
    count: u64,
    left: f32,
    right: f32,
    events: &mut Vec<BlinkEvent>,
) {
    for _ in 0..count {
        events.extend(tracker.update(blink_input(*ts, left, right)));
        *ts += 10;
    }
}

/// Runs a single closure episode at 10 ms granularity and returns the events
/// emitted by the time it is classified (including trailing open frames).
fn run_blink(
    tracker: &mut BlinkTracker,
    start_ts: u64,
    duration_ms: u64,
    left: bool,
    right: bool,
) -> (u64, Vec<BlinkEvent>) {
    let mut events = Vec::new();
    let mut ts = start_ts;
    frames(tracker, &mut ts, 1, 0.0, 0.0, &mut events);
    let closed_frames = (duration_ms / 10).max(1);
    frames(
        tracker,
        &mut ts,
        closed_frames,
        if left { 1.0 } else { 0.0 },
        if right { 1.0 } else { 0.0 },
        &mut events,
    );
    let mut waited = 0;
    while waited < 400 && events.is_empty() {
        frames(tracker, &mut ts, 1, 0.0, 0.0, &mut events);
        waited += 10;
    }
    (ts, events)
}

// --- Blink taxonomy --------------------------------------------------------

#[test]
fn involuntary_blink_classified_with_refined_duration() {
    let mut t = tracker();
    let (_, events) = run_blink(&mut t, 0, 120, true, true);
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.kind, BlinkKind::Involuntary);
    assert!((90..=160).contains(&event.duration_ms), "duration {}", event.duration_ms);
    assert!(event.left_ms.is_some() && event.right_ms.is_some());
    assert!(event.wink_eye.is_none());
}

#[test]
fn intentional_long_blink_threshold_bands() {
    let mut t = tracker();
    let (_, short) = run_blink(&mut t, 0, 430, true, true);
    assert_eq!(short[0].kind, BlinkKind::Involuntary, "430 ms stays below the 450 ms threshold");

    let mut t = tracker();
    let (_, long) = run_blink(&mut t, 0, 470, true, true);
    assert_eq!(long[0].kind, BlinkKind::IntentionalLongBlink);
    assert!((450..=500).contains(&long[0].duration_ms));

    let mut t = tracker();
    let (_, mid) = run_blink(&mut t, 0, 520, true, true);
    assert_eq!(mid[0].kind, BlinkKind::IntentionalLongBlink);
    assert!((490..=560).contains(&mid[0].duration_ms));
}

#[test]
fn prolonged_closure_classified() {
    let mut t = tracker();
    let (_, events) = run_blink(&mut t, 0, 1400, true, true);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, BlinkKind::Prolonged);
    assert!(events[0].duration_ms > 1200);
}

#[test]
fn wink_vs_short_single_eye_closure() {
    let mut t = tracker();
    let (_, wink) = run_blink(&mut t, 0, 420, true, false);
    assert_eq!(wink[0].kind, BlinkKind::Wink);
    assert_eq!(wink[0].wink_eye, Some(Eye::Left));
    assert!((390..=470).contains(&wink[0].duration_ms));

    let mut t = tracker();
    let (_, short) = run_blink(&mut t, 0, 150, true, false);
    assert_eq!(short[0].kind, BlinkKind::AsymmetricNoisy);
    assert!(short[0].wink_eye.is_none());
}

#[test]
fn involuntary_doublet_detected_within_250ms_gap() {
    let mut t = tracker();
    let mut ts = 0u64;
    let mut events = Vec::new();
    frames(&mut t, &mut ts, 1, 0.0, 0.0, &mut events);
    frames(&mut t, &mut ts, 15, 1.0, 1.0, &mut events);
    frames(&mut t, &mut ts, 15, 0.0, 0.0, &mut events); // ~150 ms gap; first event fires here
    frames(&mut t, &mut ts, 15, 1.0, 1.0, &mut events);
    frames(&mut t, &mut ts, 40, 0.0, 0.0, &mut events);
    assert_eq!(events.len(), 2, "events: {events:?}");
    assert_eq!(events[0].kind, BlinkKind::Involuntary);
    assert_eq!(events[1].kind, BlinkKind::InvoluntaryDoublet);
}

#[test]
fn separated_blinks_are_not_a_doublet() {
    let mut t = tracker();
    let mut ts = 0u64;
    let mut events = Vec::new();
    frames(&mut t, &mut ts, 1, 0.0, 0.0, &mut events);
    frames(&mut t, &mut ts, 15, 1.0, 1.0, &mut events);
    frames(&mut t, &mut ts, 40, 0.0, 0.0, &mut events);
    frames(&mut t, &mut ts, 15, 1.0, 1.0, &mut events);
    frames(&mut t, &mut ts, 40, 0.0, 0.0, &mut events);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, BlinkKind::Involuntary);
    assert_eq!(events[1].kind, BlinkKind::Involuntary);
}

#[test]
fn gap_joining_merges_flicker_during_a_long_blink() {
    let mut t = tracker();
    let mut ts = 0u64;
    let mut events = Vec::new();
    frames(&mut t, &mut ts, 1, 0.0, 0.0, &mut events);
    frames(&mut t, &mut ts, 30, 1.0, 1.0, &mut events); // 300 ms closed
    frames(&mut t, &mut ts, 3, 0.0, 0.0, &mut events); // 30 ms flicker (< 120 ms join gap)
    frames(&mut t, &mut ts, 30, 1.0, 1.0, &mut events); // resumes closing
    frames(&mut t, &mut ts, 40, 0.0, 0.0, &mut events);
    assert_eq!(events.len(), 1, "flicker should merge into one episode: {events:?}");
    assert_eq!(events[0].kind, BlinkKind::IntentionalLongBlink);
    assert!(events[0].duration_ms >= 550, "merged duration {}", events[0].duration_ms);
}

#[test]
fn unobserved_frames_are_ignored() {
    let mut t = tracker();
    let silent = BlinkInput { ts_ms: 100, left_score: None, right_score: None, observed: false };
    assert!(t.update(silent).is_empty());
    assert!(!t.any_eye_closed());
    assert!(t.update(blink_input(110, 1.0, 1.0)).is_empty()); // single frame is not a closure
    assert!(t.any_eye_closed());
    assert!(t.both_eyes_closed());
}

// --- IntentEngine helpers --------------------------------------------------

fn target(ts: u64, x: f32, y: f32, fixation: bool) -> PointerTarget {
    PointerTarget {
        epoch: EPOCH,
        ts_ms: ts,
        display_id: 0,
        x,
        y,
        confidence: 0.95,
        fixation,
        source: PointerSource::Gaze,
    }
}

fn tick(
    ts: u64,
    x: f32,
    y: f32,
    fixation: bool,
    left: Option<f32>,
    right: Option<f32>,
    guards: IntentGuards,
) -> IntentTick {
    IntentTick {
        epoch: EPOCH,
        ts_ms: ts,
        pointer: Some(target(ts, x, y, fixation)),
        left_score: left,
        right_score: right,
        blink_observed: true,
        guards,
    }
}

fn open_tick(ts: u64, x: f32, y: f32, fixation: bool) -> IntentTick {
    tick(ts, x, y, fixation, Some(0.0), Some(0.0), IntentGuards::default())
}

fn closed_tick(ts: u64, x: f32, y: f32) -> IntentTick {
    tick(ts, x, y, false, Some(1.0), Some(1.0), IntentGuards::default())
}

type ClickInfo = (ClickButton, GestureKind, f32, f32);

fn click_info(events: &[IntentEvent]) -> Option<ClickInfo> {
    for event in events {
        if let IntentEvent::ClickIntent { button, gesture, target, .. } = event {
            return Some((*button, *gesture, target.x, target.y));
        }
    }
    None
}

fn all_click_gestures(events: &[IntentEvent]) -> Vec<GestureKind> {
    events
        .iter()
        .filter_map(|e| match e {
            IntentEvent::ClickIntent { gesture, .. } => Some(*gesture),
            _ => None,
        })
        .collect()
}

fn hover_for(engine: &mut IntentEngine, ts: &mut u64, x: f32, y: f32, ms: u64) {
    let end = *ts + ms;
    while *ts < end {
        engine.update(open_tick(*ts, x, y, true));
        *ts += 33;
    }
}

// --- IntentEngine tests ----------------------------------------------------

#[test]
fn dwell_click_then_rearm_requires_movement() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    let start = ts;
    let mut clicked: Option<(u64, ClickInfo)> = None;
    for _ in 0..60 {
        let events = engine.update(open_tick(ts, 400.0, 300.0, true));
        if let Some(info) = click_info(&events) {
            clicked = Some((ts, info));
            ts += 33;
            break;
        }
        ts += 33;
    }
    let (click_ts, (button, gesture, x, y)) = clicked.expect("dwell click should fire");
    assert_eq!(button, ClickButton::Left);
    assert_eq!(gesture, GestureKind::Dwell);
    assert!((x - 400.0).abs() < 0.01 && (y - 300.0).abs() < 0.01);
    assert!(click_ts - start >= 700, "dwell fired too early: {} ms", click_ts - start);
    assert!(click_ts - start < 1400, "dwell fired too late: {} ms", click_ts - start);
    assert_eq!(engine.state(), IntentState::Cooldown);
    assert!(engine.dwell_progress().is_none());

    // Holding the same spot never re-clicks (re-arm rule keeps Cooldown).
    let mut reclicks = 0;
    for _ in 0..70 {
        if click_info(&engine.update(open_tick(ts, 400.0, 300.0, true))).is_some() {
            reclicks += 1;
        }
        ts += 33;
    }
    assert_eq!(reclicks, 0, "resting on the clicked spot must not re-click");
    assert_eq!(engine.state(), IntentState::Cooldown);

    // Moving past the re-arm threshold re-arms the engine.
    engine.update(open_tick(ts, 700.0, 300.0, false));
    ts += 33;
    let mut second: Option<(u64, ClickInfo)> = None;
    for _ in 0..40 {
        if let Some(info) = click_info(&engine.update(open_tick(ts, 700.0, 300.0, true))) {
            second = Some((ts, info));
            break;
        }
        ts += 33;
    }
    let (second_ts, (b2, g2, x2, y2)) = second.expect("second dwell click after moving");
    assert_eq!(b2, ClickButton::Left);
    assert_eq!(g2, GestureKind::Dwell);
    assert!((x2 - 700.0).abs() < 0.01 && (y2 - 300.0).abs() < 0.01);
    assert!(second_ts > click_ts + 2000, "second click must respect cooldown + re-arm");
}

#[test]
fn guards_suppress_dwell_clicks() {
    let cases = [
        (
            IntentGuards { arm_grace_elapsed: false, ..IntentGuards::default() },
            GuardDenial::ArmGrace,
        ),
        (
            IntentGuards { chord_modifiers_up: false, ..IntentGuards::default() },
            GuardDenial::ChordModifiersDown,
        ),
    ];
    for (guards, expected) in cases {
        let mut engine = IntentEngine::new(IntentConfig::default());
        let mut ts = 33u64;
        let mut saw_click = false;
        let mut saw_suppressed = false;
        for _ in 0..60 {
            let events = engine.update(tick(ts, 400.0, 300.0, true, Some(0.0), Some(0.0), guards));
            if click_info(&events).is_some() {
                saw_click = true;
            }
            if events.iter().any(
                |e| matches!(e, IntentEvent::ClickSuppressed { reason, .. } if *reason == expected),
            ) {
                saw_suppressed = true;
            }
            ts += 33;
        }
        assert!(!saw_click, "click leaked with failing guard {expected:?}");
        assert!(saw_suppressed, "expected suppression reason {expected:?}");
    }

    // Foreground-changed guard prevents acquiring/hovering entirely.
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    let mut saw_click = false;
    for _ in 0..60 {
        let mut guards = IntentGuards::default();
        guards.foreground_changed = true;
        if click_info(&engine.update(tick(ts, 400.0, 300.0, true, Some(0.0), Some(0.0), guards)))
            .is_some()
        {
            saw_click = true;
        }
        ts += 33;
    }
    assert!(!saw_click);
}

#[test]
fn foreground_change_cancels_dwell() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    let mut started = false;
    for _ in 0..25 {
        let events = engine.update(open_tick(ts, 400.0, 300.0, true));
        ts += 33;
        if events.iter().any(|e| matches!(e, IntentEvent::DwellStarted { .. })) {
            started = true;
            break;
        }
    }
    assert!(started);
    hover_for(&mut engine, &mut ts, 400.0, 300.0, 165);

    let mut guards = IntentGuards::default();
    guards.foreground_changed = true;
    let events = engine.update(tick(ts, 400.0, 300.0, true, Some(0.0), Some(0.0), guards));
    ts += 33;
    assert!(events.iter().any(|e| matches!(
        e,
        IntentEvent::DwellCanceled { reason: DwellCancelReason::ForegroundChanged, .. }
    )));
    assert_eq!(engine.state(), IntentState::Acquiring);
    assert!(engine.dwell_progress().is_none());

    // The cancellation resets valid-gaze time: 660 ms is not enough for
    // 250 ms acquire + 700 ms dwell, so no click has fired yet.
    let mut clicked = false;
    for _ in 0..20 {
        if click_info(&engine.update(open_tick(ts, 400.0, 300.0, true))).is_some() {
            clicked = true;
        }
        ts += 33;
    }
    assert!(!clicked);
}

#[test]
fn intentional_long_blink_triggers_click_at_frozen_gaze() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    hover_for(&mut engine, &mut ts, 500.0, 400.0, 429);
    assert!(matches!(engine.state(), IntentState::Hovering | IntentState::Dwell));

    let mut events = Vec::new();
    for _ in 0..19 {
        events.extend(engine.update(closed_tick(ts, 500.0, 400.0)));
        ts += 33;
    }
    assert!(events.iter().any(|e| matches!(e, IntentEvent::PointerFreeze { frozen: true, .. })));
    assert!(click_info(&events).is_none(), "no click while the eyes are still closed");
    assert_eq!(engine.state(), IntentState::BlinkPending);

    let mut click: Option<(u64, ClickInfo)> = None;
    let mut saw_unfreeze = false;
    let mut ignored = Vec::new();
    for _ in 0..40 {
        let evs = engine.update(open_tick(ts, 500.0, 400.0, true));
        if evs.iter().any(|e| matches!(e, IntentEvent::PointerFreeze { frozen: false, .. })) {
            saw_unfreeze = true;
        }
        for event in &evs {
            if let IntentEvent::BlinkIgnored { reason, .. } = event {
                ignored.push(*reason);
            }
        }
        if let Some(info) = click_info(&evs) {
            click = Some((ts, info));
            break;
        }
        ts += 33;
    }
    let (_, (button, gesture, x, y)) = click.expect("long blink should click after reopen");
    assert_eq!(button, ClickButton::Left);
    assert_eq!(gesture, GestureKind::LongBlink);
    assert!((x - 500.0).abs() < 0.01 && (y - 400.0).abs() < 0.01);
    assert!(saw_unfreeze, "pointer freeze must lift on reopen");
    assert!(ignored.is_empty(), "unexpected blink rejection: {ignored:?}");
}

#[test]
fn involuntary_blink_pauses_and_resumes_dwell() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    let mut started = false;
    for _ in 0..25 {
        let events = engine.update(open_tick(ts, 450.0, 350.0, true));
        ts += 33;
        if events.iter().any(|e| matches!(e, IntentEvent::DwellStarted { .. })) {
            started = true;
            break;
        }
    }
    assert!(started);

    let mut during_blink = Vec::new();
    for _ in 0..4 {
        during_blink.extend(engine.update(closed_tick(ts, 450.0, 350.0)));
        ts += 33;
    }
    assert!(click_info(&during_blink).is_none());
    assert_eq!(engine.state(), IntentState::BlinkPending);

    let mut click: Option<ClickInfo> = None;
    let mut ignored = Vec::new();
    for _ in 0..40 {
        let events = engine.update(open_tick(ts, 450.0, 350.0, true));
        for event in &events {
            if let IntentEvent::BlinkIgnored { reason, .. } = event {
                ignored.push(*reason);
            }
        }
        if let Some(info) = click_info(&events) {
            click = Some(info);
            break;
        }
        ts += 33;
    }
    let (button, gesture, x, y) = click.expect("paused dwell should resume and click");
    assert_eq!(button, ClickButton::Left);
    assert_eq!(gesture, GestureKind::Dwell);
    assert!((x - 450.0).abs() < 0.01 && (y - 350.0).abs() < 0.01);
    assert!(ignored.is_empty());
}

#[test]
fn spatial_guard_rejects_blink_during_unstable_gaze() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    let mut started = false;
    for _ in 0..25 {
        let events = engine.update(open_tick(ts, 400.0, 400.0, true));
        ts += 33;
        if events.iter().any(|e| matches!(e, IntentEvent::DwellStarted { .. })) {
            started = true;
            break;
        }
    }
    assert!(started);

    // Last three gaze samples are 150 px apart, well beyond the 1.5 deg
    // (~57 px) pre-blink cluster radius.
    for (x, y) in [(550.0, 400.0), (400.0, 400.0), (550.0, 400.0)] {
        engine.update(open_tick(ts, x, y, true));
        ts += 33;
    }

    let mut events = Vec::new();
    for _ in 0..19 {
        events.extend(engine.update(closed_tick(ts, 550.0, 400.0)));
        ts += 33;
    }
    let mut ignored = None;
    let mut gestures = Vec::new();
    for _ in 0..40 {
        let evs = engine.update(open_tick(ts, 550.0, 400.0, true));
        gestures.extend(all_click_gestures(&evs));
        for event in &evs {
            if let IntentEvent::BlinkIgnored { reason, .. } = event {
                ignored = Some(*reason);
            }
        }
        ts += 33;
        if ignored.is_some() {
            break;
        }
    }
    assert!(!gestures.contains(&GestureKind::LongBlink), "unstable gaze must not blink-click");
    assert_eq!(ignored, Some(BlinkIgnoreReason::SpatialGuardFailed));
}

#[test]
fn prolonged_closure_is_ignored() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    hover_for(&mut engine, &mut ts, 500.0, 400.0, 396);

    let mut closed_events = Vec::new();
    for _ in 0..44 {
        closed_events.extend(engine.update(closed_tick(ts, 500.0, 400.0)));
        ts += 33;
    }
    assert!(!all_click_gestures(&closed_events).contains(&GestureKind::LongBlink));

    let mut seen = None;
    let mut gestures = all_click_gestures(&closed_events);
    for _ in 0..40 {
        let evs = engine.update(open_tick(ts, 500.0, 400.0, true));
        gestures.extend(all_click_gestures(&evs));
        for event in &evs {
            if let IntentEvent::BlinkIgnored { kind, reason, .. } = event {
                seen = Some((*kind, *reason));
            }
        }
        ts += 33;
        if seen.is_some() {
            break;
        }
    }
    assert!(!gestures.contains(&GestureKind::LongBlink));
    assert_eq!(seen, Some((BlinkKind::Prolonged, BlinkIgnoreReason::Prolonged)));
}

#[test]
fn wink_right_click_requires_enabled_setup() {
    // Enabled: wink produces a right click at the frozen target.
    let mut enabled = IntentConfig::default();
    enabled.right_click = RightClickMode::Wink;
    enabled.wink_enabled = true;
    let mut engine = IntentEngine::new(enabled);
    let mut ts = 33u64;
    hover_for(&mut engine, &mut ts, 600.0, 500.0, 396);
    let mut closed_events = Vec::new();
    for _ in 0..14 {
        closed_events.extend(engine.update(tick(
            ts,
            600.0,
            500.0,
            false,
            Some(1.0),
            Some(0.0),
            IntentGuards::default(),
        )));
        ts += 33;
    }
    assert!(click_info(&closed_events).is_none());
    let mut click = None;
    for _ in 0..30 {
        let evs = engine.update(open_tick(ts, 600.0, 500.0, true));
        if let Some(info) = click_info(&evs) {
            click = Some(info);
            break;
        }
        ts += 33;
    }
    let (button, gesture, x, y) = click.expect("wink should right-click when enabled");
    assert_eq!(button, ClickButton::Right);
    assert_eq!(gesture, GestureKind::Wink);
    assert!((x - 600.0).abs() < 0.01 && (y - 500.0).abs() < 0.01);

    // Default (off): wink is ignored with RightClickDisabled.
    let mut disabled = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    hover_for(&mut disabled, &mut ts, 600.0, 500.0, 396);
    for _ in 0..14 {
        disabled.update(tick(
            ts,
            600.0,
            500.0,
            false,
            Some(1.0),
            Some(0.0),
            IntentGuards::default(),
        ));
        ts += 33;
    }
    let mut ignored = None;
    let mut gestures = Vec::new();
    for _ in 0..30 {
        let evs = disabled.update(open_tick(ts, 600.0, 500.0, true));
        gestures.extend(all_click_gestures(&evs));
        for event in &evs {
            if let IntentEvent::BlinkIgnored { reason, .. } = event {
                ignored = Some(*reason);
            }
        }
        ts += 33;
        if ignored.is_some() {
            break;
        }
    }
    assert!(gestures.is_empty());
    assert_eq!(ignored, Some(BlinkIgnoreReason::RightClickDisabled));
}

#[test]
fn dwell_90_percent_plus_blink_emits_single_dwell_click() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    let mut started = false;
    for _ in 0..25 {
        let events = engine.update(open_tick(ts, 500.0, 300.0, true));
        ts += 33;
        if events.iter().any(|e| matches!(e, IntentEvent::DwellStarted { .. })) {
            started = true;
            break;
        }
    }
    assert!(started);

    // 20 ticks = 660 ms of dwell (< 700 ms click, but >= 90% progress).
    let mut pre_events = Vec::new();
    for _ in 0..20 {
        pre_events.extend(engine.update(open_tick(ts, 500.0, 300.0, true)));
        ts += 33;
    }
    assert!(all_click_gestures(&pre_events).is_empty());
    assert!(engine.dwell_progress().unwrap_or(0.0) >= 0.9);

    let mut all_events = Vec::new();
    for _ in 0..19 {
        all_events.extend(engine.update(closed_tick(ts, 500.0, 300.0)));
        ts += 33;
    }
    for _ in 0..40 {
        let evs = engine.update(open_tick(ts, 500.0, 300.0, true));
        let has_ignored = evs.iter().any(|e| matches!(e, IntentEvent::BlinkIgnored { .. }));
        all_events.extend(evs);
        ts += 33;
        if has_ignored {
            break;
        }
    }
    let gestures = all_click_gestures(&all_events);
    assert_eq!(gestures, vec![GestureKind::Dwell], "exactly one dwell click expected");
    assert!(all_events.iter().any(|e| matches!(
        e,
        IntentEvent::BlinkIgnored { reason: BlinkIgnoreReason::DwellPrecedence, .. }
    )));
}

#[test]
fn epoch_change_resets_engine_and_events_use_new_epoch() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    hover_for(&mut engine, &mut ts, 400.0, 300.0, 330);
    let next_epoch = EPOCH.next();
    let tick = IntentTick {
        epoch: next_epoch,
        ts_ms: ts,
        pointer: Some(PointerTarget { epoch: next_epoch, ..target(ts, 400.0, 300.0, true) }),
        left_score: Some(0.0),
        right_score: Some(0.0),
        blink_observed: true,
        guards: IntentGuards::default(),
    };
    let events = engine.update(tick);
    assert_eq!(engine.epoch(), next_epoch);
    // The reset emits Searching for the new epoch, then the valid pointer in
    // the same tick starts a fresh Acquiring phase.
    assert_eq!(engine.state(), IntentState::Acquiring);
    assert!(events.iter().any(|e| matches!(
        e,
        IntentEvent::StateChanged { epoch, state: IntentState::Searching, .. } if *epoch == next_epoch
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        IntentEvent::StateChanged { epoch, state: IntentState::Acquiring, .. } if *epoch == next_epoch
    )));
    assert!(click_info(&events).is_none());
}

#[test]
fn session_tracking_false_aborts_to_searching() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    let mut started = false;
    for _ in 0..25 {
        let events = engine.update(open_tick(ts, 400.0, 300.0, true));
        ts += 33;
        if events.iter().any(|e| matches!(e, IntentEvent::DwellStarted { .. })) {
            started = true;
            break;
        }
    }
    assert!(started);

    let mut guards = IntentGuards::default();
    guards.session_tracking = false;
    let events = engine.update(tick(ts, 400.0, 300.0, true, Some(0.0), Some(0.0), guards));
    assert_eq!(engine.state(), IntentState::Searching);
    assert!(events
        .iter()
        .any(|e| matches!(e, IntentEvent::StateChanged { state: IntentState::Searching, .. })));
    assert!(events.iter().any(|e| matches!(e, IntentEvent::DwellCanceled { .. })));
    assert!(click_info(&events).is_none());
}

#[test]
fn long_blink_after_click_respects_cooldown_or_rearm() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    let mut click_count = 0;
    // First dwell click at (400,300).
    for _ in 0..60 {
        if click_info(&engine.update(open_tick(ts, 400.0, 300.0, true))).is_some() {
            click_count += 1;
            ts += 33;
            break;
        }
        ts += 33;
    }
    assert_eq!(click_count, 1);
    // Continue at the same spot for a bit (no re-arm), then long blink.
    hover_for(&mut engine, &mut ts, 400.0, 300.0, 132);
    let mut events = Vec::new();
    for _ in 0..19 {
        events.extend(engine.update(closed_tick(ts, 400.0, 300.0)));
        ts += 33;
    }
    for _ in 0..30 {
        let evs = engine.update(open_tick(ts, 400.0, 300.0, true));
        let has_ignored = evs.iter().any(|e| matches!(e, IntentEvent::BlinkIgnored { .. }));
        events.extend(evs);
        ts += 33;
        if has_ignored {
            break;
        }
    }
    assert!(all_click_gestures(&events).is_empty(), "long blink at clicked spot must not fire");
    assert!(events.iter().any(|e| matches!(
        e,
        IntentEvent::BlinkIgnored {
            reason: BlinkIgnoreReason::Cooldown | BlinkIgnoreReason::NotRearmed,
            ..
        }
    )));
}

#[test]
fn pointer_freeze_is_emitted_on_closure_edges() {
    let mut engine = IntentEngine::new(IntentConfig::default());
    let mut ts = 33u64;
    hover_for(&mut engine, &mut ts, 480.0, 320.0, 396);
    let onset = engine.update(closed_tick(ts, 480.0, 320.0));
    assert!(onset.iter().any(|e| matches!(e, IntentEvent::PointerFreeze { frozen: true, .. })));
    ts += 33;
    for _ in 0..3 {
        engine.update(closed_tick(ts, 480.0, 320.0));
        ts += 33;
    }
    let reopen = engine.update(open_tick(ts, 480.0, 320.0, true));
    assert!(reopen.iter().any(|e| matches!(e, IntentEvent::PointerFreeze { frozen: false, .. })));
    // The short closure is involuntary; no click should have been produced.
    assert!(click_info(&onset).is_none());
    assert!(click_info(&reopen).is_none());
    let _ = Point::new(0.0, 0.0);
}

#[test]
fn weak_eye_asymmetric_long_pair_still_intentional() {
    // One eye barely crosses the close threshold (weak signal / uneven
    // lighting): the pair fails the overlap/duration-match gate, but the
    // longer eye held past the intentional minimum, so it must still
    // classify as an intentional long blink instead of asymmetric noise.
    let mut t = tracker();
    let mut ts = 0u64;
    let mut events = Vec::new();
    frames(&mut t, &mut ts, 2, 0.0, 0.0, &mut events);
    // Left eye closed ~600 ms; right eye closed ~600 ms but only weakly
    // crossing the threshold late, producing a short, late episode.
    for _ in 0..30 {
        events.extend(t.update(blink_input(ts, 1.0, 0.0)));
        ts += 10;
    }
    for _ in 0..30 {
        events.extend(t.update(blink_input(ts, 1.0, 1.0)));
        ts += 10;
    }
    for _ in 0..30 {
        events.extend(t.update(blink_input(ts, 1.0, 0.0)));
        ts += 10;
    }
    frames(&mut t, &mut ts, 60, 0.0, 0.0, &mut events);
    assert!(!events.is_empty(), "expected a classified blink event");
    let long = events.iter().find(|e| e.duration_ms >= 450).expect("long event");
    assert_eq!(long.kind, BlinkKind::IntentionalLongBlink, "events: {events:?}");
    assert!(long.left_ms.is_some() && long.right_ms.is_some());
}

#[test]
fn short_asymmetric_pair_stays_noisy() {
    let mut t = tracker();
    let mut ts = 0u64;
    let mut events = Vec::new();
    frames(&mut t, &mut ts, 2, 0.0, 0.0, &mut events);
    for _ in 0..10 {
        events.extend(t.update(blink_input(ts, 1.0, 0.0)));
        ts += 10;
    }
    for _ in 0..6 {
        events.extend(t.update(blink_input(ts, 1.0, 1.0)));
        ts += 10;
    }
    frames(&mut t, &mut ts, 60, 0.0, 0.0, &mut events);
    assert!(!events.is_empty());
    assert_eq!(events[0].kind, BlinkKind::AsymmetricNoisy, "events: {events:?}");
}
