//! Chord parsing/validation and the pure chord-detection state machine.

use heimdall_core::chord::{Chord, ChordError, Key, Modifier, ModifierMask, NamedKey};
use heimdall_core::chord_detector::{
    ChordAction, ChordDetector, ChordDetectorConfig, KeyInput, PhysicalKey,
};

fn pk(m: Modifier) -> PhysicalKey {
    PhysicalKey::Modifier(m)
}

fn down(ts: u64, key: PhysicalKey) -> KeyInput {
    KeyInput { ts_ms: ts, key, down: true, repeat: false }
}

fn up(ts: u64, key: PhysicalKey) -> KeyInput {
    KeyInput { ts_ms: ts, key, down: false, repeat: false }
}

fn space() -> PhysicalKey {
    PhysicalKey::Named(NamedKey::Space)
}

fn toggle_count(actions: &[ChordAction]) -> usize {
    actions.iter().filter(|a| **a == ChordAction::Toggle).count()
}

// --- Chord model -----------------------------------------------------------

#[test]
fn parses_and_canonicalizes_modifier_only_chords() {
    let chord = Chord::parse("Ctrl+Win").unwrap();
    assert_eq!(chord.to_string(), "Ctrl+Win");
    assert!(chord.is_modifier_only());
    assert_eq!(chord.modifiers(), &[Modifier::Ctrl, Modifier::Win]);
    assert_eq!(chord.modifier_count(), 2);

    assert_eq!(Chord::parse("win+control").unwrap().to_string(), "Ctrl+Win");
    let all = Chord::parse("win+shift+alt+ctrl").unwrap();
    assert_eq!(all.to_string(), "Ctrl+Alt+Shift+Win");
    assert_eq!(all.modifiers(), &[Modifier::Ctrl, Modifier::Alt, Modifier::Shift, Modifier::Win]);
}

#[test]
fn parses_chords_with_keys_including_aliases() {
    let chord = Chord::parse("ctrl+alt+space").unwrap();
    assert_eq!(chord.to_string(), "Ctrl+Alt+Space");
    assert_eq!(chord.key(), Some(Key::Named(NamedKey::Space)));
    assert!(!chord.is_modifier_only());

    let fkey = Chord::parse("Shift+Ctrl+F12").unwrap();
    assert_eq!(fkey.to_string(), "Ctrl+Shift+F12");
    assert_eq!(fkey.key(), Some(Key::Named(NamedKey::Function(12))));

    let letter = Chord::parse("Ctrl+a").unwrap();
    assert_eq!(letter.to_string(), "Ctrl+A");
    assert_eq!(letter.key(), Some(Key::Char('A')));
}

#[test]
fn rejects_invalid_chords() {
    assert_eq!(Chord::parse(""), Err(ChordError::Empty));
    assert_eq!(Chord::parse("   "), Err(ChordError::Empty));
    assert_eq!(Chord::parse("Ctrl"), Err(ChordError::TooFewModifiers));
    assert_eq!(Chord::parse("Win"), Err(ChordError::TooFewModifiers));
    assert_eq!(Chord::parse("A"), Err(ChordError::BareKey));
    assert_eq!(Chord::parse("A+B"), Err(ChordError::TooManyKeys));
    assert_eq!(Chord::parse("Ctrl+A+B"), Err(ChordError::TooManyKeys));
    assert_eq!(Chord::parse("Ctrl+Ctrl+Win"), Err(ChordError::DuplicateModifier("Ctrl".into())));
    assert_eq!(Chord::parse("Ctrl+Esc"), Err(ChordError::ForbiddenKey("Escape")));
    assert_eq!(Chord::parse("Ctrl+Alt+Delete"), Err(ChordError::ReservedChord));
    assert_eq!(Chord::parse("Ctrl+Alt+Del"), Err(ChordError::ReservedChord));
    assert!(matches!(Chord::parse("Ctrl+Nope"), Err(ChordError::UnknownToken(_))));
    assert!(matches!(Chord::parse("Ctrl++Win"), Err(ChordError::Malformed(_))));
}

#[test]
fn chord_serde_roundtrip_uses_canonical_string() {
    let chord = Chord::parse("Win+Ctrl").unwrap();
    let json = serde_json::to_string(&chord).unwrap();
    assert_eq!(json, "\"Ctrl+Win\"");
    let back: Chord = serde_json::from_str(&json).unwrap();
    assert_eq!(back, chord);
}

#[test]
fn chord_modifier_mask_and_platform_defaults() {
    let chord = Chord::parse("Ctrl+Shift+Space").unwrap();
    let mask = chord.modifier_mask();
    assert!(mask.contains(Modifier::Ctrl));
    assert!(mask.contains(Modifier::Shift));
    assert!(!mask.contains(Modifier::Alt));
    assert!(!mask.is_empty());
    assert_eq!(mask.bits(), 0b0101);

    let default = Chord::platform_default();
    assert!(!default.is_modifier_only() || default.modifier_count() >= 2);
    let fallback = Chord::platform_fallback();
    assert!(fallback.modifier_count() >= 1);

    assert_eq!(Chord::configured_or_default(None), Chord::platform_default());
    let custom = Chord::parse("Ctrl+Alt+Space").unwrap();
    assert_eq!(Chord::configured_or_default(Some(custom.clone())), custom);
}

#[test]
fn modifier_mask_helpers() {
    let mut mask = ModifierMask::empty();
    assert!(mask.is_empty());
    mask.insert(Modifier::Ctrl);
    mask.insert(Modifier::Win);
    assert!(mask.contains(Modifier::Ctrl));
    assert!(!mask.contains(Modifier::Alt));
    mask.remove(Modifier::Ctrl);
    assert!(!mask.contains(Modifier::Ctrl));
    assert_eq!(mask.bits(), 0b1000);
}

// --- Chord detector --------------------------------------------------------

fn detector_for(chord: &str) -> ChordDetector {
    let chord = Chord::parse(chord).unwrap();
    ChordDetector::new(ChordDetectorConfig::new(chord, None, false))
}

fn detector_with_secondary(chord: &str, secondary: &str) -> ChordDetector {
    let chord = Chord::parse(chord).unwrap();
    let secondary = Chord::parse(secondary).unwrap();
    ChordDetector::new(ChordDetectorConfig::new(chord, Some(secondary), false))
}

#[test]
fn modifier_only_chord_fires_on_clean_release_win_then_ctrl() {
    let mut detector = detector_for("Ctrl+Win");
    let d = detector.on_key(down(100, pk(Modifier::Ctrl)));
    assert!(!d.consume);
    assert!(d.actions.iter().any(|a| matches!(
        a,
        ChordAction::PhysicalModifiersChanged(m) if m.contains(Modifier::Ctrl)
    )));
    let d = detector.on_key(down(110, pk(Modifier::Win)));
    assert!(!d.consume);
    assert_eq!(toggle_count(&d.actions), 0);

    // Win released first: consumed (Start-menu suppression), no toggle yet.
    let d = detector.on_key(up(200, pk(Modifier::Win)));
    assert!(d.consume);
    assert_eq!(toggle_count(&d.actions), 0);
    // Ctrl released within the release window: chord fires.
    let d = detector.on_key(up(230, pk(Modifier::Ctrl)));
    assert_eq!(toggle_count(&d.actions), 1);
    assert!(detector.physical_modifiers().is_empty());
}

#[test]
fn modifier_only_chord_fires_on_release_with_ctrl_released_first() {
    let mut detector = detector_for("Ctrl+Win");
    detector.on_key(down(100, pk(Modifier::Ctrl)));
    detector.on_key(down(110, pk(Modifier::Win)));
    let d = detector.on_key(up(200, pk(Modifier::Ctrl)));
    assert!(!d.consume);
    assert_eq!(toggle_count(&d.actions), 0);
    let d = detector.on_key(up(230, pk(Modifier::Win)));
    assert!(d.consume);
    assert_eq!(toggle_count(&d.actions), 1);
}

#[test]
fn third_key_cancels_modifier_only_candidate() {
    let mut detector = detector_for("Ctrl+Win");
    detector.on_key(down(100, pk(Modifier::Ctrl)));
    detector.on_key(down(110, pk(Modifier::Win)));
    // Ctrl+Win+D must not toggle.
    detector.on_key(down(150, PhysicalKey::Char('D')));
    let d = detector.on_key(up(200, pk(Modifier::Win)));
    assert!(!d.consume);
    assert_eq!(toggle_count(&d.actions), 0);
    detector.on_key(up(210, PhysicalKey::Char('D')));
    let d = detector.on_key(up(230, pk(Modifier::Ctrl)));
    assert_eq!(toggle_count(&d.actions), 0);
}

#[test]
fn release_window_exceeded_does_not_fire() {
    let mut detector = detector_for("Ctrl+Win");
    detector.on_key(down(100, pk(Modifier::Ctrl)));
    detector.on_key(down(110, pk(Modifier::Win)));
    detector.on_key(up(200, pk(Modifier::Win)));
    // Releasing Ctrl 200 ms after Win exceeds the 150 ms release window.
    let d = detector.on_key(up(400, pk(Modifier::Ctrl)));
    assert_eq!(toggle_count(&d.actions), 0);
}

#[test]
fn key_chord_fires_on_press_and_consumes_key() {
    let mut detector = detector_for("Ctrl+Alt+Space");
    assert!(!detector.on_key(down(100, pk(Modifier::Ctrl))).consume);
    assert!(!detector.on_key(down(110, pk(Modifier::Alt))).consume);
    let d = detector.on_key(down(120, space()));
    assert!(d.consume);
    assert_eq!(toggle_count(&d.actions), 1);
    let up_d = detector.on_key(up(200, space()));
    assert!(up_d.consume);
    assert_eq!(toggle_count(&up_d.actions), 0);
    detector.on_key(up(210, pk(Modifier::Alt)));
    detector.on_key(up(220, pk(Modifier::Ctrl)));
}

#[test]
fn toggle_debounce_ignores_rapid_retriggers() {
    let mut detector = detector_for("Ctrl+Alt+Space");
    detector.on_key(down(100, pk(Modifier::Ctrl)));
    detector.on_key(down(110, pk(Modifier::Alt)));
    let first = detector.on_key(down(120, space()));
    assert_eq!(toggle_count(&first.actions), 1);
    detector.on_key(up(150, space()));
    // Second chord within 250 ms debounce window: no toggle.
    let again = detector.on_key(down(200, space()));
    assert_eq!(toggle_count(&again.actions), 0);
    detector.on_key(up(230, space()));
    // After the debounce window: fires again.
    let later = detector.on_key(down(500, space()));
    assert_eq!(toggle_count(&later.actions), 1);
}

#[test]
fn modifier_to_key_rollover_window_is_enforced() {
    let mut detector = detector_for("Ctrl+Alt+Space");
    // Ctrl may be held from earlier, but the chord key must follow the last
    // modifier press within chord_window_ms (80 ms).
    detector.on_key(down(0, pk(Modifier::Ctrl)));
    detector.on_key(down(100, pk(Modifier::Alt)));
    let late = detector.on_key(down(300, space()));
    assert_eq!(toggle_count(&late.actions), 0);
    detector.on_key(up(310, space()));
    detector.on_key(up(320, pk(Modifier::Alt)));
    detector.on_key(up(330, pk(Modifier::Ctrl)));

    // Fresh press within the window works.
    detector.on_key(down(1_000, pk(Modifier::Ctrl)));
    detector.on_key(down(1_010, pk(Modifier::Alt)));
    let d = detector.on_key(down(1_050, space()));
    assert_eq!(toggle_count(&d.actions), 1);
}

#[test]
fn chord_key_taps_while_modifiers_held_retrigger_after_debounce() {
    let mut detector = detector_for("Ctrl+Alt+Space");
    detector.on_key(down(100, pk(Modifier::Ctrl)));
    detector.on_key(down(110, pk(Modifier::Alt)));
    assert_eq!(toggle_count(&detector.on_key(down(120, space())).actions), 1);
    detector.on_key(up(160, space()));
    assert_eq!(toggle_count(&detector.on_key(down(200, space())).actions), 0); // debounced
    detector.on_key(up(230, space()));
    assert_eq!(toggle_count(&detector.on_key(down(500, space())).actions), 1);
}

#[test]
fn esc_consumed_only_while_armed() {
    let mut detector = detector_for("Ctrl+Alt+Space");
    let esc = PhysicalKey::Named(NamedKey::Escape);
    let unarmed = detector.on_key(down(100, esc));
    assert!(!unarmed.consume);
    assert!(unarmed.actions.is_empty());

    detector.set_armed(true);
    let armed = detector.on_key(down(300, esc));
    assert!(armed.consume);
    assert_eq!(armed.actions, vec![ChordAction::CancelKey]);

    detector.set_armed(false);
    let unarmed_again = detector.on_key(down(500, esc));
    assert!(!unarmed_again.consume);
    assert!(unarmed_again.actions.is_empty());
}

#[test]
fn auto_repeat_is_ignored() {
    let mut detector = detector_for("Ctrl+Alt+Space");
    detector.on_key(down(100, pk(Modifier::Ctrl)));
    detector.on_key(down(110, pk(Modifier::Alt)));
    let first = detector.on_key(down(120, space()));
    assert_eq!(toggle_count(&first.actions), 1);
    // Auto-repeat key-down events do not re-fire or toggle.
    let repeat = detector.on_key(KeyInput { ts_ms: 160, key: space(), down: true, repeat: true });
    assert_eq!(toggle_count(&repeat.actions), 0);
    assert!(repeat.consume);
    let later_repeat =
        detector.on_key(KeyInput { ts_ms: 900, key: space(), down: true, repeat: true });
    assert_eq!(toggle_count(&later_repeat.actions), 0);
}

#[test]
fn hold_mode_engages_and_releases_modifier_only_chord() {
    let chord = Chord::parse("Ctrl+Win").unwrap();
    let mut detector = ChordDetector::new(ChordDetectorConfig::new(chord, None, true));
    detector.on_key(down(100, pk(Modifier::Ctrl)));
    let d = detector.on_key(down(110, pk(Modifier::Win)));
    assert!(d.consume);
    assert!(d.actions.contains(&ChordAction::HoldEngaged));
    assert_eq!(toggle_count(&d.actions), 0);
    assert!(detector.physical_modifiers().contains(Modifier::Win));

    let d = detector.on_key(up(300, pk(Modifier::Win)));
    assert!(d.consume);
    assert!(d.actions.contains(&ChordAction::HoldReleased));
    detector.on_key(up(350, pk(Modifier::Ctrl)));
    assert!(detector.physical_modifiers().is_empty());
}

#[test]
fn hold_mode_engages_and_releases_key_chord() {
    let chord = Chord::parse("Ctrl+Alt+Space").unwrap();
    let mut detector = ChordDetector::new(ChordDetectorConfig::new(chord, None, true));
    detector.on_key(down(100, pk(Modifier::Ctrl)));
    detector.on_key(down(110, pk(Modifier::Alt)));
    let d = detector.on_key(down(120, space()));
    assert!(d.consume);
    assert!(d.actions.contains(&ChordAction::HoldEngaged));
    let d = detector.on_key(up(500, space()));
    assert!(d.consume);
    assert!(d.actions.contains(&ChordAction::HoldReleased));
}

#[test]
fn secondary_chord_is_detected() {
    let mut detector = detector_with_secondary("Ctrl+Win", "Ctrl+Alt+Space");
    detector.on_key(down(100, pk(Modifier::Ctrl)));
    detector.on_key(down(110, pk(Modifier::Alt)));
    let d = detector.on_key(down(120, space()));
    assert_eq!(toggle_count(&d.actions), 1);
    assert!(d.consume);
}

#[test]
fn physical_modifier_mask_tracks_pressed_state() {
    let mut detector = detector_for("Ctrl+Alt+Space");
    detector.on_key(down(100, pk(Modifier::Ctrl)));
    assert_eq!(detector.physical_modifiers().bits(), Modifier::Ctrl.bit());
    detector.on_key(down(110, pk(Modifier::Win)));
    assert!(detector.physical_modifiers().contains(Modifier::Ctrl));
    assert!(detector.physical_modifiers().contains(Modifier::Win));
    detector.on_key(up(200, pk(Modifier::Win)));
    assert!(!detector.physical_modifiers().contains(Modifier::Win));
    detector.on_key(up(210, pk(Modifier::Ctrl)));
    assert!(detector.physical_modifiers().is_empty());
}

#[test]
fn key_chord_consumes_modifier_events_only_as_needed() {
    // Ctrl/Alt downs are not consumed; the chord key down and up are.
    let mut detector = detector_for("Ctrl+Alt+Space");
    assert!(!detector.on_key(down(100, pk(Modifier::Ctrl))).consume);
    assert!(!detector.on_key(down(110, pk(Modifier::Alt))).consume);
    assert!(detector.on_key(down(120, space())).consume);
    assert!(detector.on_key(up(200, space())).consume);
    assert!(!detector.on_key(up(210, pk(Modifier::Alt))).consume);
}

#[test]
fn fn_modifier_is_supported_and_default_chord_is_fn_space() {
    let chord = Chord::parse("fn+space").unwrap();
    assert_eq!(chord.to_string(), "Fn+Space");
    assert_eq!(chord.modifiers(), &[Modifier::Fn]);
    assert_eq!(chord.key(), Some(Key::Named(NamedKey::Space)));
    assert!(chord.modifier_mask().contains(Modifier::Fn));
    assert_eq!(Modifier::ORDER.len(), 5);

    let all = Chord::parse("Fn+Win+Shift+Alt+Ctrl").unwrap();
    assert_eq!(all.to_string(), "Ctrl+Alt+Shift+Win+Fn");

    let default = Chord::platform_default();
    assert_eq!(default.to_string(), "Fn+Space");
    assert_eq!(default.modifiers(), &[Modifier::Fn]);
    assert_eq!(default.key(), Some(Key::Named(NamedKey::Space)));

    // The Fn+Space chord fires through the pure detector like any key chord.
    let mut detector = detector_for("Fn+Space");
    assert!(!detector.on_key(down(100, pk(Modifier::Fn))).consume);
    let fired = detector.on_key(down(110, space()));
    assert!(fired.consume);
    assert_eq!(toggle_count(&fired.actions), 1);
    assert!(detector.on_key(up(150, space())).consume);
    assert!(!detector.on_key(up(160, pk(Modifier::Fn))).consume);
}
