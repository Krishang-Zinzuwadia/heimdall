//! Pure chord-detection state machine shared by platform hotkey adapters.
//!
//! Semantics (`docs/05-activation-and-hotkeys.md` §6):
//! * Modifier-only chords fire on **clean release**: all members down, no extra
//!   key pressed while held, all members released within `release_window_ms`.
//!   This prevents `Ctrl+Win+<key>` OS shortcuts from triggering the chord.
//! * Key chords fire on the key's press edge once all modifiers are down within
//!   `chord_window_ms`; the key event is consumed so the focused app never sees it.
//! * Pressing any non-chord key while a modifier-only chord is held cancels the
//!   candidate.
//! * `Consume` flags implement Win/Super suppression and `Esc` consumption while
//!   armed; `PhysicalModifiersChanged` feeds the modifier-leak guard.
//! * Hold mode emits `HoldEngaged` on completion and `HoldReleased` when any
//!   member lifts; chord member key events are consumed while held.

use crate::chord::{Chord, Key, Modifier, ModifierMask, NamedKey};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Platform-independent physical key token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PhysicalKey {
    Modifier(Modifier),
    Named(NamedKey),
    Char(char),
    /// Any other key (cannot be a chord member, but cancels candidates).
    Other(u16),
}

/// Actions emitted by the detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChordAction {
    Toggle,
    HoldEngaged,
    HoldReleased,
    CancelKey,
    PhysicalModifiersChanged(ModifierMask),
}

/// One raw key transition handed to the detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyInput {
    pub ts_ms: u64,
    pub key: PhysicalKey,
    pub down: bool,
    pub repeat: bool,
}

/// Detector output for one key event: actions to dispatch and whether the
/// platform hook/tap should swallow the event.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyDecision {
    pub actions: Vec<ChordAction>,
    pub consume: bool,
}

/// Detector configuration built from the `[hotkey]` config section.
#[derive(Debug, Clone, PartialEq)]
pub struct ChordDetectorConfig {
    pub chord: Chord,
    pub secondary: Option<Chord>,
    pub hold_mode: bool,
    pub chord_window_ms: u64,
    pub release_window_ms: u64,
    pub toggle_debounce_ms: u64,
    pub consume_win_release: bool,
}

impl ChordDetectorConfig {
    /// Defaults matching `docs/05` §6 (`chord_window_ms = 80`,
    /// `release_window_ms = 150`, `toggle_debounce_ms = 250`).
    pub fn new(chord: Chord, secondary: Option<Chord>, hold_mode: bool) -> Self {
        Self {
            chord,
            secondary,
            hold_mode,
            chord_window_ms: 80,
            release_window_ms: 150,
            toggle_debounce_ms: 250,
            consume_win_release: true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    chord_idx: usize,
    first_release_ms: Option<u64>,
}

/// Pure chord detection state machine.
#[derive(Debug, Clone)]
pub struct ChordDetector {
    config: ChordDetectorConfig,
    pressed: HashMap<PhysicalKey, u32>,
    modifiers: ModifierMask,
    consumed_up: HashSet<PhysicalKey>,
    candidate: Option<Candidate>,
    hold_active: Option<usize>,
    /// Timestamp of the most recent chord-modifier press, used to bound the
    /// modifier-to-key rollover window for key chords.
    last_modifier_down_ms: [Option<u64>; 2],
    last_toggle_ms: Option<u64>,
    armed: bool,
}

impl ChordDetector {
    pub fn new(config: ChordDetectorConfig) -> Self {
        Self {
            config,
            pressed: HashMap::new(),
            modifiers: ModifierMask::empty(),
            consumed_up: HashSet::new(),
            candidate: None,
            hold_active: None,
            last_modifier_down_ms: [None, None],
            last_toggle_ms: None,
            armed: false,
        }
    }

    pub fn config(&self) -> &ChordDetectorConfig {
        &self.config
    }

    /// Updates config between sessions (caller should reset held state).
    pub fn set_config(&mut self, config: ChordDetectorConfig) {
        self.config = config;
    }

    /// While armed, `Esc` is consumed and emitted as `CancelKey`.
    pub fn set_armed(&mut self, armed: bool) {
        self.armed = armed;
    }

    pub fn physical_modifiers(&self) -> ModifierMask {
        self.modifiers
    }

    /// Clears all pressed/candidate state (e.g. after focus loss).
    pub fn reset(&mut self) {
        self.pressed.clear();
        self.consumed_up.clear();
        self.candidate = None;
        self.hold_active = None;
        self.last_modifier_down_ms = [None, None];
        self.modifiers = ModifierMask::empty();
    }

    fn chord_count(&self) -> usize {
        if self.config.secondary.is_some() {
            2
        } else {
            1
        }
    }

    fn chord_for(&self, idx: usize) -> Option<&Chord> {
        match idx {
            0 => Some(&self.config.chord),
            1 => self.config.secondary.as_ref(),
            _ => None,
        }
    }

    fn key_matches_chord_key(chord_key: Key, physical: PhysicalKey) -> bool {
        match (chord_key, physical) {
            (Key::Named(a), PhysicalKey::Named(b)) => a == b,
            (Key::Char(a), PhysicalKey::Char(b)) => a.eq_ignore_ascii_case(&b),
            _ => false,
        }
    }

    fn is_member(chord: &Chord, key: PhysicalKey) -> bool {
        match key {
            PhysicalKey::Modifier(m) => chord.has_modifier(m),
            PhysicalKey::Other(_) => false,
            other => chord.key().map(|k| Self::key_matches_chord_key(k, other)).unwrap_or(false),
        }
    }

    fn key_pressed(&self, key: PhysicalKey) -> bool {
        self.pressed.get(&key).copied().unwrap_or(0) > 0
    }

    fn chord_key_down(&self, chord: &Chord) -> bool {
        match chord.key() {
            Some(k) => self
                .pressed
                .iter()
                .any(|(physical, count)| *count > 0 && Self::key_matches_chord_key(k, *physical)),
            None => true,
        }
    }

    fn modifiers_down(&self, chord: &Chord) -> usize {
        chord.modifiers().iter().filter(|m| self.key_pressed(PhysicalKey::Modifier(**m))).count()
    }

    fn members_pressed(&self, chord: &Chord) -> usize {
        let mut count = self.modifiers_down(chord);
        if let Some(k) = chord.key() {
            if self
                .pressed
                .iter()
                .any(|(physical, c)| *c > 0 && Self::key_matches_chord_key(k, *physical))
            {
                count += 1;
            }
        }
        count
    }

    fn all_members_down(&self, chord: &Chord) -> bool {
        self.modifiers_down(chord) == chord.modifiers().len() && self.chord_key_down(chord)
    }

    fn chord_has_extra_key(&self, chord: &Chord) -> bool {
        self.pressed.iter().any(|(key, count)| *count > 0 && !Self::is_member(chord, *key))
    }

    fn expire(&mut self, ts_ms: u64) {
        if let Some(cand) = self.candidate {
            if let Some(first_release) = cand.first_release_ms {
                if ts_ms.saturating_sub(first_release) > self.config.release_window_ms {
                    self.candidate = None;
                }
            }
        }
    }

    fn emit_toggle(&mut self, ts_ms: u64, decision: &mut KeyDecision) {
        if let Some(last) = self.last_toggle_ms {
            if ts_ms.saturating_sub(last) < self.config.toggle_debounce_ms {
                return;
            }
        }
        self.last_toggle_ms = Some(ts_ms);
        decision.actions.push(ChordAction::Toggle);
    }

    fn consume_chord_members(&mut self, chord: &Chord) {
        for m in chord.modifiers() {
            self.consumed_up.insert(PhysicalKey::Modifier(*m));
        }
    }

    fn clear_consumed_chord_members(&mut self, chord: &Chord) {
        for m in chord.modifiers() {
            self.consumed_up.remove(&PhysicalKey::Modifier(*m));
        }
    }

    /// Processes one key event and returns actions plus the consume decision.
    pub fn on_key(&mut self, input: KeyInput) -> KeyDecision {
        let mut decision = KeyDecision::default();
        self.expire(input.ts_ms);

        if input.down && input.repeat {
            if self.consumed_up.contains(&input.key) {
                decision.consume = true;
            }
            return decision;
        }

        // Esc is consumed while armed and reported as a cancel action.
        if input.down && self.armed && input.key == PhysicalKey::Named(NamedKey::Escape) {
            decision.actions.push(ChordAction::CancelKey);
            decision.consume = true;
            return decision;
        }

        let n_chords = self.chord_count();

        if input.down {
            *self.pressed.entry(input.key).or_insert(0) += 1;
            if let PhysicalKey::Modifier(m) = input.key {
                self.modifiers.insert(m);
                decision.actions.push(ChordAction::PhysicalModifiersChanged(self.modifiers));
            }
            // The chord rollover window is measured from the most recent
            // chord-modifier press to the chord key press (a modifier held from
            // earlier must not block later key taps while it stays down).
            for i in 0..n_chords {
                if let (PhysicalKey::Modifier(m), Some(chord)) = (input.key, self.chord_for(i)) {
                    if chord.has_modifier(m) {
                        self.last_modifier_down_ms[i] = Some(input.ts_ms);
                    }
                }
            }

            // A non-member key (or a re-press during the release window) cancels a candidate.
            if let Some(cand) = self.candidate {
                let is_member = self
                    .chord_for(cand.chord_idx)
                    .map(|c| Self::is_member(c, input.key))
                    .unwrap_or(false);
                if !is_member || cand.first_release_ms.is_some() {
                    self.candidate = None;
                }
            }

            for i in 0..n_chords {
                let Some(chord) = self.chord_for(i).cloned() else {
                    continue;
                };
                if !Self::is_member(&chord, input.key) {
                    continue;
                }
                if !self.all_members_down(&chord) {
                    continue;
                }
                // Rollover window applies to key chords (last modifier -> key).
                // Modifier-only chords fire on clean release and need no window.
                let window_ok = if chord.key().is_some() {
                    self.last_modifier_down_ms[i]
                        .map(|start| {
                            input.ts_ms.saturating_sub(start) <= self.config.chord_window_ms
                        })
                        .unwrap_or(true)
                } else {
                    true
                };
                if !window_ok {
                    continue;
                }
                match chord.key() {
                    Some(_) => {
                        let is_key_token = !matches!(input.key, PhysicalKey::Modifier(_))
                            && chord
                                .key()
                                .map(|k| Self::key_matches_chord_key(k, input.key))
                                .unwrap_or(false);
                        if !is_key_token {
                            continue;
                        }
                        if self.config.hold_mode {
                            decision.actions.push(ChordAction::HoldEngaged);
                            self.hold_active = Some(i);
                            self.consumed_up.insert(input.key);
                            self.consume_chord_members(&chord);
                            decision.consume = true;
                        } else if self.candidate.is_none() {
                            decision.consume = true;
                            self.consumed_up.insert(input.key);
                            if self.config.consume_win_release && chord.has_modifier(Modifier::Win)
                            {
                                self.consumed_up.insert(PhysicalKey::Modifier(Modifier::Win));
                            }
                            self.emit_toggle(input.ts_ms, &mut decision);
                        }
                    }
                    None => {
                        if self.config.hold_mode {
                            if self.hold_active != Some(i) {
                                decision.actions.push(ChordAction::HoldEngaged);
                                self.hold_active = Some(i);
                                self.consume_chord_members(&chord);
                                decision.consume = true;
                            }
                        } else if self.candidate.is_none() && !self.chord_has_extra_key(&chord) {
                            self.candidate =
                                Some(Candidate { chord_idx: i, first_release_ms: None });
                        }
                    }
                }
            }
        } else {
            // Release: decrement pressed counts and update the modifier mask.
            let mut modifier_released = false;
            if let Some(count) = self.pressed.get_mut(&input.key) {
                if *count > 1 {
                    *count -= 1;
                } else {
                    self.pressed.remove(&input.key);
                    if matches!(input.key, PhysicalKey::Modifier(_)) {
                        modifier_released = true;
                    }
                }
            }
            if let PhysicalKey::Modifier(m) = input.key {
                if modifier_released && !self.key_pressed(input.key) {
                    self.modifiers.remove(m);
                    decision.actions.push(ChordAction::PhysicalModifiersChanged(self.modifiers));
                }
            }

            if self.consumed_up.remove(&input.key) {
                decision.consume = true;
            }

            // Hold mode release.
            if let Some(idx) = self.hold_active {
                let release = if let Some(chord) = self.chord_for(idx).cloned() {
                    if Self::is_member(&chord, input.key) {
                        decision.consume = true;
                    }
                    if !self.all_members_down(&chord) {
                        Some(chord)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(chord) = release {
                    decision.actions.push(ChordAction::HoldReleased);
                    self.hold_active = None;
                    self.clear_consumed_chord_members(&chord);
                }
            }

            // Modifier-only toggle candidate release handling.
            if let Some(mut cand) = self.candidate {
                let handled = if let Some(chord) = self.chord_for(cand.chord_idx).cloned() {
                    if chord.is_modifier_only()
                        && !self.config.hold_mode
                        && Self::is_member(&chord, input.key)
                    {
                        if cand.first_release_ms.is_none() {
                            cand.first_release_ms = Some(input.ts_ms);
                        }
                        if self.config.consume_win_release
                            && input.key == PhysicalKey::Modifier(Modifier::Win)
                        {
                            decision.consume = true;
                        }
                        if self.members_pressed(&chord) == 0 {
                            let first_release = cand.first_release_ms.unwrap_or(input.ts_ms);
                            let span = input.ts_ms.saturating_sub(first_release);
                            self.candidate = None;
                            if span <= self.config.release_window_ms {
                                self.emit_toggle(input.ts_ms, &mut decision);
                            }
                            true
                        } else {
                            self.candidate = Some(cand);
                            true
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !handled && self.candidate.is_some() {
                    self.candidate = Some(cand);
                }
            }

            for i in 0..n_chords {
                if let Some(chord) = self.chord_for(i) {
                    let key_released = !matches!(input.key, PhysicalKey::Modifier(_))
                        && chord
                            .key()
                            .map(|k| Self::key_matches_chord_key(k, input.key))
                            .unwrap_or(false);
                    let any_modifier_down = chord
                        .modifiers()
                        .iter()
                        .any(|m| self.key_pressed(PhysicalKey::Modifier(*m)));
                    if key_released || !any_modifier_down {
                        self.last_modifier_down_ms[i] = None;
                    }
                }
            }
        }

        self.expire(input.ts_ms);
        decision
    }
}
