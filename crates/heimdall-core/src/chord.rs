//! Activation chord model: canonical parsing/formatting and validation.
//!
//! Grammar (docs/05-activation-and-hotkeys.md §2):
//! * `modifiers := one or more of Ctrl, Alt, Shift, Win, Fn`
//! * `key := optional single non-modifier key`
//! * A modifier-only chord needs **at least two** modifiers.
//! * A chord with a key needs at least one modifier; bare keys are rejected.
//! * Canonical order is `Ctrl+Alt+Shift+Win+Fn+Key`.
//!
//! `Esc` and `Ctrl+Alt+Delete` are forbidden. Chords are serialized as their
//! canonical string form so TOML config stays human-readable.

use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

/// Modifier keys. Enum order defines canonical display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
    Win,
    /// Fn / function modifier. Only observable where the OS delivers it
    /// (macOS exposes it as the secondary-Fn event flag); most Windows/Linux
    /// keyboards handle Fn in firmware and never send it to the OS.
    Fn,
}

impl Modifier {
    /// Canonical order: Ctrl, Alt, Shift, Win, Fn.
    pub const ORDER: [Modifier; 5] =
        [Modifier::Ctrl, Modifier::Alt, Modifier::Shift, Modifier::Win, Modifier::Fn];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ctrl => "Ctrl",
            Self::Alt => "Alt",
            Self::Shift => "Shift",
            Self::Win => "Win",
            Self::Fn => "Fn",
        }
    }

    pub const fn bit(self) -> u8 {
        match self {
            Self::Ctrl => 0b0000_0001,
            Self::Alt => 0b0000_0010,
            Self::Shift => 0b0000_0100,
            Self::Win => 0b0000_1000,
            Self::Fn => 0b0001_0000,
        }
    }

    fn parse(token: &str) -> Option<Self> {
        match token.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => Some(Self::Ctrl),
            "alt" | "option" | "opt" => Some(Self::Alt),
            "shift" => Some(Self::Shift),
            "win" | "windows" | "super" | "meta" | "cmd" | "command" => Some(Self::Win),
            "fn" | "function" => Some(Self::Fn),
            _ => None,
        }
    }
}

/// Bitset of physically held modifiers, shared with platform adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModifierMask(pub u8);

impl ModifierMask {
    pub const fn empty() -> Self {
        Self(0)
    }

    pub fn insert(&mut self, modifier: Modifier) {
        self.0 |= modifier.bit();
    }

    pub fn remove(&mut self, modifier: Modifier) {
        self.0 &= !modifier.bit();
    }

    pub const fn contains(self, modifier: Modifier) -> bool {
        self.0 & modifier.bit() != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn bits(self) -> u8 {
        self.0
    }
}

/// Named non-modifier keys supported in chords.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NamedKey {
    Escape,
    Space,
    Tab,
    Enter,
    Backspace,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Function(u8),
}

impl NamedKey {
    fn parse(token: &str) -> Option<Self> {
        match token.to_ascii_lowercase().as_str() {
            "esc" | "escape" => Some(Self::Escape),
            "space" => Some(Self::Space),
            "tab" => Some(Self::Tab),
            "enter" | "return" => Some(Self::Enter),
            "backspace" => Some(Self::Backspace),
            "delete" | "del" => Some(Self::Delete),
            "home" => Some(Self::Home),
            "end" => Some(Self::End),
            "pageup" | "pgup" => Some(Self::PageUp),
            "pagedown" | "pgdn" => Some(Self::PageDown),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            other if other.starts_with('f') && other.len() >= 2 => {
                let n: u8 = other[1..].parse().ok()?;
                if (1..=24).contains(&n) {
                    Some(Self::Function(n))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Escape => "Esc".into(),
            Self::Space => "Space".into(),
            Self::Tab => "Tab".into(),
            Self::Enter => "Enter".into(),
            Self::Backspace => "Backspace".into(),
            Self::Delete => "Delete".into(),
            Self::Home => "Home".into(),
            Self::End => "End".into(),
            Self::PageUp => "PageUp".into(),
            Self::PageDown => "PageDown".into(),
            Self::Up => "Up".into(),
            Self::Down => "Down".into(),
            Self::Left => "Left".into(),
            Self::Right => "Right".into(),
            Self::Function(n) => format!("F{n}"),
        }
    }
}

/// A non-modifier key token in a chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Key {
    /// A single printable ASCII character, stored uppercase for letters.
    Char(char),
    Named(NamedKey),
}

impl Key {
    fn parse(token: &str) -> Result<Self, ChordError> {
        let mut chars = token.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            if c.is_ascii_alphanumeric() {
                return Ok(Self::Char(c.to_ascii_uppercase()));
            }
            if matches!(c, '`' | '-' | '=' | '[' | ']' | '\\' | ';' | '\'' | ',' | '.' | '/') {
                return Ok(Self::Char(c));
            }
            return Err(ChordError::UnknownToken(token.to_string()));
        }
        NamedKey::parse(token)
            .map(Self::Named)
            .ok_or_else(|| ChordError::UnknownToken(token.to_string()))
    }

    pub fn label(self) -> String {
        match self {
            Self::Char(c) => c.to_string(),
            Self::Named(named) => named.label(),
        }
    }
}

/// Chord validation / parsing errors.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ChordError {
    #[error("chord is empty")]
    Empty,
    #[error("malformed chord token: {0:?}")]
    Malformed(String),
    #[error("unknown key or modifier: {0:?}")]
    UnknownToken(String),
    #[error("duplicate modifier: {0}")]
    DuplicateModifier(String),
    #[error("chord has more than one non-modifier key")]
    TooManyKeys,
    #[error("a chord needs at least one modifier")]
    BareKey,
    #[error("a modifier-only chord needs at least two modifiers")]
    TooFewModifiers,
    #[error("key {0} cannot be used in a chord")]
    ForbiddenKey(&'static str),
    #[error("chord is reserved by the operating system")]
    ReservedChord,
}

/// A parsed activation chord. Construction always yields a canonical value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Chord {
    modifiers: Vec<Modifier>,
    key: Option<Key>,
}

impl Chord {
    /// Builds a validated chord from parts, sorting/deduplicating modifiers.
    pub fn new(modifiers: &[Modifier], key: Option<Key>) -> Result<Self, ChordError> {
        let mut sorted: Vec<Modifier> = Vec::with_capacity(modifiers.len());
        for modifier in modifiers {
            if sorted.contains(modifier) {
                return Err(ChordError::DuplicateModifier(modifier.label().to_string()));
            }
            sorted.push(*modifier);
        }
        sorted.sort();
        let chord = Self { modifiers: sorted, key };
        chord.validate()?;
        Ok(chord)
    }

    /// Parses a chord from its canonical (or alias) string form.
    pub fn parse(input: &str) -> Result<Self, ChordError> {
        input.parse()
    }

    fn validate(&self) -> Result<(), ChordError> {
        match self.key {
            None => {
                if self.modifiers.len() < 2 {
                    return Err(ChordError::TooFewModifiers);
                }
            }
            Some(key) => {
                if self.modifiers.is_empty() {
                    return Err(ChordError::BareKey);
                }
                if key == Key::Named(NamedKey::Escape) {
                    return Err(ChordError::ForbiddenKey("Escape"));
                }
                if key == Key::Named(NamedKey::Delete)
                    && self.modifiers == [Modifier::Ctrl, Modifier::Alt]
                {
                    return Err(ChordError::ReservedChord);
                }
            }
        }
        Ok(())
    }

    pub fn modifiers(&self) -> &[Modifier] {
        &self.modifiers
    }

    pub fn key(&self) -> Option<Key> {
        self.key
    }

    pub fn is_modifier_only(&self) -> bool {
        self.key.is_none()
    }

    pub fn has_modifier(&self, modifier: Modifier) -> bool {
        self.modifiers.contains(&modifier)
    }

    pub fn modifier_count(&self) -> usize {
        self.modifiers.len()
    }

    pub fn modifier_mask(&self) -> ModifierMask {
        let mut mask = ModifierMask::empty();
        for modifier in &self.modifiers {
            mask.insert(*modifier);
        }
        mask
    }

    /// Default activation chord: `Fn+Space`.
    ///
    /// Note: `Fn` is only delivered to the OS on some platforms/keyboards
    /// (macOS exposes it; most Windows/Linux keyboards handle it in firmware).
    /// `platform_fallback()` is the OS-visible alternate, and the chord is
    /// always configurable.
    pub fn platform_default() -> Self {
        Self::parse("Fn+Space").expect("platform default chord is valid")
    }

    /// Fallback chord used when the primary cannot be registered.
    pub fn platform_fallback() -> Self {
        let raw = if cfg!(target_os = "windows") {
            "Ctrl+Alt+Space"
        } else if cfg!(target_os = "macos") {
            "Ctrl+Alt"
        } else {
            "Ctrl+Alt+Space"
        };
        Self::parse(raw).expect("platform fallback chord is valid")
    }

    /// The chord that should be listened for: configured value or platform default.
    pub fn configured_or_default(configured: Option<Chord>) -> Chord {
        configured.unwrap_or_else(Self::platform_default)
    }
}

impl FromStr for Chord {
    type Err = ChordError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(ChordError::Empty);
        }
        let mut modifiers: Vec<Modifier> = Vec::new();
        let mut key: Option<Key> = None;
        for raw_token in trimmed.split('+') {
            let token = raw_token.trim();
            if token.is_empty() {
                return Err(ChordError::Malformed(trimmed.to_string()));
            }
            if let Some(modifier) = Modifier::parse(token) {
                if modifiers.contains(&modifier) {
                    return Err(ChordError::DuplicateModifier(modifier.label().to_string()));
                }
                modifiers.push(modifier);
            } else {
                if key.is_some() {
                    return Err(ChordError::TooManyKeys);
                }
                key = Some(Key::parse(token)?);
            }
        }
        Self::new(&modifiers, key)
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<String> = self.modifiers.iter().map(|m| m.label().to_string()).collect();
        if let Some(key) = self.key {
            parts.push(key.label());
        }
        write!(f, "{}", parts.join("+"))
    }
}

impl Serialize for Chord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Chord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(de::Error::custom)
    }
}
