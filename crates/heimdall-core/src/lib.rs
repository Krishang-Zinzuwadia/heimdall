//! Pure domain logic for Heimdall: session state machine, chord model, tracker
//! math, calibration, and blink/dwell intent. No I/O, no platform APIs.

pub mod blink;
pub mod calibration;
pub mod chord;
pub mod chord_detector;
pub mod intent;
pub mod session;
pub mod tracker;

pub use blink::{BlinkEvent, BlinkInput, BlinkKind, BlinkThresholds, BlinkTracker, Eye};
pub use calibration::{
    compute_layout_fingerprint, fit_affine_refinement, AffineRefinement, FeatureVector, RidgeFit,
    ScreenMapping, ValidationMetrics, ValidationStatus, FEATURE_DIM,
};
pub use chord::{Chord, ChordError, Key, Modifier, ModifierMask, NamedKey};
pub use chord_detector::{
    ChordAction, ChordDetector, ChordDetectorConfig, KeyDecision, KeyInput, PhysicalKey,
};
pub use intent::{
    BlinkIgnoreReason, ClickButton, ClickTarget, DwellCancelReason, GestureKind, GuardDenial,
    IntentEngine, IntentEvent, IntentGuards, IntentState, IntentTick,
};
pub use session::{
    ActivationEffect, ActivationEvent, ActivationFsm, ActivationTiming, ArmSource, DisarmReason,
    InjectionPermit, PermitDenial, SessionEpoch, SessionState, Transition,
};
pub use tracker::{
    Deadband, DisplayRect, FixationDetector, GazeMotion, MouseOverridePolicy, MousePreemption,
    OneEuro2D, OneEuroFilter, OneEuroParams, Point, PointerSource, PointerTarget, SmoothingKind,
    Tracker, TrackerConfig, TrackerSample,
};
