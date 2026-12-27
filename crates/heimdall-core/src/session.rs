//! Activation/session state machine.
//!
//! Implements the state contract in `docs/01-architecture.md` §6 and
//! `docs/05-activation-and-hotkeys.md` §5–8:
//!
//! * All camera, inference, pointer, and click activity is gated by `SessionState`.
//! * A [`SessionEpoch`] is bumped on every arm/disarm and pause/resume boundary;
//!   stale frames/events are rejected by comparing epochs.
//! * Disarm cancels gestures first, asks the injector to become idle, and only
//!   then stops capture / closes the camera.
//! * Clicks are never permitted within the arm grace window or while chord keys
//!   are physically down.
//!
//! The FSM is synchronous and pure: callers feed events and a monotonic
//! timestamp, then execute the returned [`ActivationEffect`]s.

use serde::{Deserialize, Serialize};

/// Monotonic session generation counter. Incremented on arm, disarm, and
/// pause/resume transitions so stale samples can be dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct SessionEpoch(pub u64);

impl SessionEpoch {
    /// The epoch before any session has been armed.
    pub const fn initial() -> Self {
        Self(0)
    }

    /// Returns the next epoch value (wrapping only on u64 overflow).
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }

    /// Returns `true` when `candidate` belongs to this epoch.
    pub const fn is_current(self, candidate: SessionEpoch) -> bool {
        self.0 == candidate.0
    }
}

/// Activation state. Mirrors the state table in `docs/01-architecture.md` §6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Disarmed,
    Arming,
    Calibrating,
    Tracking,
    Paused,
    Disarming,
    Fault,
}

impl SessionState {
    /// Whether the camera may be open in this state (privacy invariant C1).
    pub const fn camera_allowed(self) -> bool {
        matches!(self, Self::Arming | Self::Calibrating | Self::Tracking | Self::Paused)
    }

    /// Whether a gaze session is active (arming through paused).
    pub const fn is_armed(self) -> bool {
        self.camera_allowed()
    }

    /// Whether gaze-driven pointer movement is allowed.
    pub const fn pointer_movement_allowed(self) -> bool {
        matches!(self, Self::Tracking)
    }

    /// Whether any click injection is allowed (before per-click guards).
    pub const fn clicks_allowed(self) -> bool {
        matches!(self, Self::Tracking)
    }
}

/// What asked for the session to be armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArmSource {
    Chord,
    Tray,
    External,
    Test,
}

/// Why a session is being disarmed. Used for diagnostics and priority ordering
/// by the orchestration layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisarmReason {
    ToggleChord,
    HoldReleased,
    CancelKey,
    TrayStop,
    ExternalCommand,
    FaceLostTimeout,
    SessionLocked,
    Suspend,
    DisplayChanged,
    CameraUnplugged,
    PermissionRevoked,
    ConfigChanged,
    CalibrationAborted,
    ArmTimeout,
    InjectorFailure,
    InternalFault,
    CameraFailed,
    MouseOverride,
}

impl DisarmReason {
    /// Higher values take precedence when multiple disarm requests race in the
    /// same tick (docs/05 §8).
    pub const fn priority(self) -> u8 {
        match self {
            Self::InternalFault | Self::InjectorFailure | Self::CameraFailed => 1,
            Self::SessionLocked | Self::Suspend => 2,
            Self::CameraUnplugged | Self::DisplayChanged | Self::PermissionRevoked => 3,
            Self::CancelKey => 4,
            Self::ToggleChord | Self::HoldReleased => 5,
            Self::TrayStop | Self::ExternalCommand | Self::MouseOverride => 6,
            Self::FaceLostTimeout
            | Self::ConfigChanged
            | Self::CalibrationAborted
            | Self::ArmTimeout => 7,
        }
    }
}

/// Inputs to the activation FSM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActivationEvent {
    ArmRequested {
        source: ArmSource,
        /// True when chord modifiers are still physically held (key chords / hold mode).
        chord_keys_down: bool,
    },
    DisarmRequested {
        reason: DisarmReason,
    },
    ChordKeysChanged {
        down: bool,
    },
    FaceLocked {
        calibration_valid: bool,
    },
    CalibrationCompleted {
        accepted: bool,
    },
    CalibrationAborted,
    FaceLost,
    FaceReacquired,
    CameraFailed {
        message: String,
    },
    CameraClosed,
    InjectorFailed {
        message: String,
    },
    Fault {
        message: String,
    },
    FaultResolved,
    SessionLocked,
    Suspended,
    DisplayChanged,
    PermissionRevoked,
    CameraUnplugged,
    /// Periodic clock advance for timeouts (arm timeout, face-lost disarm).
    Tick,
}

impl ActivationEvent {
    /// Maps events that are unconditional disarm triggers when a session is armed.
    fn disarm_reason(&self) -> Option<DisarmReason> {
        match self {
            Self::DisarmRequested { reason } => Some(*reason),
            Self::SessionLocked => Some(DisarmReason::SessionLocked),
            Self::Suspended => Some(DisarmReason::Suspend),
            Self::DisplayChanged => Some(DisarmReason::DisplayChanged),
            Self::PermissionRevoked => Some(DisarmReason::PermissionRevoked),
            Self::CameraUnplugged => Some(DisarmReason::CameraUnplugged),
            Self::CalibrationAborted => Some(DisarmReason::CalibrationAborted),
            // Pressing the chord while already armed cancels/disarms (toggle).
            Self::ArmRequested { .. } => Some(DisarmReason::ToggleChord),
            _ => None,
        }
    }
}

/// Timing parameters consumed by the FSM. Mirrors the `[activation]` config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivationTiming {
    /// Clicks are blocked for this long after entering `Tracking`.
    pub arm_grace_ms: u64,
    /// Continuous valid tracking required before a click is allowed.
    pub gaze_valid_required_ms: u64,
    /// Maximum time spent in `Arming` before disarming with `ArmTimeout`.
    pub arm_timeout_ms: u64,
    /// Face-lost timeout while `Paused` before automatic disarm.
    pub face_lost_disarm_ms: u64,
}

impl Default for ActivationTiming {
    fn default() -> Self {
        Self {
            arm_grace_ms: 400,
            gaze_valid_required_ms: 250,
            arm_timeout_ms: 1500,
            face_lost_disarm_ms: 10_000,
        }
    }
}

/// Side effects the controller must execute after a transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationEffect {
    OpenCamera,
    StartInference,
    StopInference,
    CloseCamera,
    ShowCalibration,
    HideCalibration,
    EnterTracking,
    PausePointer,
    ResumePointer,
    CancelIntents,
    EnsureInjectorIdle,
    HideOverlay,
    EmitState { state: SessionState, epoch: SessionEpoch },
    NotifyError(String),
}

/// Result of feeding one event to the FSM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub from: SessionState,
    pub to: SessionState,
    pub epoch: SessionEpoch,
    pub effects: Vec<ActivationEffect>,
    pub changed: bool,
    pub disarm_reason: Option<DisarmReason>,
}

impl Transition {
    fn noop(state: SessionState, epoch: SessionEpoch) -> Self {
        Self {
            from: state,
            to: state,
            epoch,
            effects: Vec::new(),
            changed: false,
            disarm_reason: None,
        }
    }
}

/// Final-gate permit evaluated immediately before input injection
/// (`docs/01-architecture.md` §10, `docs/05` §6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InjectionPermit {
    pub state_ok: bool,
    pub epoch_current: bool,
    pub grace_elapsed: bool,
    pub chord_modifiers_up: bool,
}

impl InjectionPermit {
    /// All predicates must hold for a click to be injected.
    pub const fn allowed(&self) -> bool {
        self.state_ok && self.epoch_current && self.grace_elapsed && self.chord_modifiers_up
    }

    /// Returns the highest-priority denial reason, or `None` when allowed.
    pub const fn denial(&self) -> Option<PermitDenial> {
        if self.allowed() {
            None
        } else if !self.state_ok {
            Some(PermitDenial::NotTracking)
        } else if !self.epoch_current {
            Some(PermitDenial::EpochMismatch)
        } else if !self.grace_elapsed {
            Some(PermitDenial::GracePeriod)
        } else {
            Some(PermitDenial::ChordModifiersDown)
        }
    }
}

/// Why an injection permit was denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermitDenial {
    NotTracking,
    EpochMismatch,
    GracePeriod,
    ChordModifiersDown,
}

/// The pure activation state machine.
#[derive(Debug, Clone)]
pub struct ActivationFsm {
    state: SessionState,
    epoch: SessionEpoch,
    timing: ActivationTiming,
    arm_started_ms: Option<u64>,
    tracking_started_ms: Option<u64>,
    paused_at_ms: Option<u64>,
    chord_keys_down: bool,
    face_locked: bool,
    calibration_valid: bool,
    fault_message: Option<String>,
}

impl ActivationFsm {
    /// Creates a disarmed FSM.
    pub fn new(timing: ActivationTiming) -> Self {
        Self {
            state: SessionState::Disarmed,
            epoch: SessionEpoch::initial(),
            timing,
            arm_started_ms: None,
            tracking_started_ms: None,
            paused_at_ms: None,
            chord_keys_down: false,
            face_locked: false,
            calibration_valid: false,
            fault_message: None,
        }
    }

    pub fn state(&self) -> SessionState {
        self.state
    }

    pub fn epoch(&self) -> SessionEpoch {
        self.epoch
    }

    pub fn timing(&self) -> ActivationTiming {
        self.timing
    }

    pub fn set_timing(&mut self, timing: ActivationTiming) {
        self.timing = timing;
    }

    pub fn arm_started_ms(&self) -> Option<u64> {
        self.arm_started_ms
    }

    pub fn tracking_started_ms(&self) -> Option<u64> {
        self.tracking_started_ms
    }

    pub fn paused_at_ms(&self) -> Option<u64> {
        self.paused_at_ms
    }

    pub fn chord_keys_down(&self) -> bool {
        self.chord_keys_down
    }

    pub fn face_locked(&self) -> bool {
        self.face_locked
    }

    pub fn calibration_valid(&self) -> bool {
        self.calibration_valid
    }

    pub fn fault_message(&self) -> Option<&str> {
        self.fault_message.as_deref()
    }

    /// Feeds an event into the FSM and returns the resulting transition.
    pub fn handle(&mut self, event: ActivationEvent, now_ms: u64) -> Transition {
        match self.state {
            SessionState::Disarmed => self.handle_disarmed(event, now_ms),
            SessionState::Arming => self.handle_arming(event, now_ms),
            SessionState::Calibrating => self.handle_calibrating(event, now_ms),
            SessionState::Tracking => self.handle_tracking(event, now_ms),
            SessionState::Paused => self.handle_paused(event, now_ms),
            SessionState::Disarming => self.handle_disarming(event, now_ms),
            SessionState::Fault => self.handle_fault(event, now_ms),
        }
    }

    /// Convenience for `handle(ActivationEvent::Tick, now_ms)`.
    pub fn advance(&mut self, now_ms: u64) -> Transition {
        self.handle(ActivationEvent::Tick, now_ms)
    }

    /// Computes the final injection permit for a candidate click. The caller
    /// supplies the physical modifier state from the hotkey layer.
    pub fn injection_permit(
        &self,
        now_ms: u64,
        sample_epoch: SessionEpoch,
        chord_modifiers_down: bool,
    ) -> InjectionPermit {
        let state_ok = self.state == SessionState::Tracking;
        let epoch_current = self.epoch.is_current(sample_epoch);
        let grace_elapsed = state_ok
            && self
                .tracking_started_ms
                .map(|start| now_ms.saturating_sub(start) >= self.timing.arm_grace_ms)
                .unwrap_or(false);
        let chord_modifiers_up = !chord_modifiers_down && !self.chord_keys_down;
        InjectionPermit { state_ok, epoch_current, grace_elapsed, chord_modifiers_up }
    }

    /// True when the arm grace window has elapsed in `Tracking`.
    pub fn arm_grace_elapsed(&self, now_ms: u64) -> bool {
        self.state == SessionState::Tracking
            && self
                .tracking_started_ms
                .map(|start| now_ms.saturating_sub(start) >= self.timing.arm_grace_ms)
                .unwrap_or(false)
    }

    // --- handlers ---------------------------------------------------------

    fn handle_disarmed(&mut self, event: ActivationEvent, now_ms: u64) -> Transition {
        match event {
            ActivationEvent::ArmRequested { chord_keys_down, .. } => {
                self.arm_started_ms = Some(now_ms);
                self.tracking_started_ms = None;
                self.paused_at_ms = None;
                self.face_locked = false;
                self.calibration_valid = false;
                self.chord_keys_down = chord_keys_down;
                self.fault_message = None;
                self.begin(
                    SessionState::Arming,
                    true,
                    vec![ActivationEffect::OpenCamera, ActivationEffect::StartInference],
                    None,
                )
            }
            _ => Transition::noop(self.state, self.epoch),
        }
    }

    fn handle_arming(&mut self, event: ActivationEvent, now_ms: u64) -> Transition {
        if let Some(reason) = event.disarm_reason() {
            return self.start_disarm(reason, now_ms);
        }
        match event {
            ActivationEvent::ChordKeysChanged { down } => {
                self.chord_keys_down = down;
                if !down {
                    if let Some(t) = self.maybe_complete_arming(now_ms) {
                        return t;
                    }
                }
                Transition::noop(self.state, self.epoch)
            }
            ActivationEvent::FaceLocked { calibration_valid } => {
                self.face_locked = true;
                self.calibration_valid = calibration_valid;
                if let Some(t) = self.maybe_complete_arming(now_ms) {
                    return t;
                }
                Transition::noop(self.state, self.epoch)
            }
            ActivationEvent::CameraFailed { message } | ActivationEvent::Fault { message } => {
                self.enter_fault(message, now_ms)
            }
            ActivationEvent::Tick => {
                let timed_out = self
                    .arm_started_ms
                    .map(|start| now_ms.saturating_sub(start) >= self.timing.arm_timeout_ms)
                    .unwrap_or(false);
                if timed_out {
                    self.start_disarm(DisarmReason::ArmTimeout, now_ms)
                } else {
                    Transition::noop(self.state, self.epoch)
                }
            }
            _ => Transition::noop(self.state, self.epoch),
        }
    }

    fn handle_calibrating(&mut self, event: ActivationEvent, now_ms: u64) -> Transition {
        if let Some(reason) = event.disarm_reason() {
            return self.start_disarm(reason, now_ms);
        }
        match event {
            ActivationEvent::CalibrationCompleted { accepted: true } => {
                self.tracking_started_ms = Some(now_ms);
                self.paused_at_ms = None;
                self.begin(
                    SessionState::Tracking,
                    true,
                    vec![
                        ActivationEffect::HideCalibration,
                        ActivationEffect::EnterTracking,
                        ActivationEffect::ResumePointer,
                    ],
                    None,
                )
            }
            ActivationEvent::CalibrationCompleted { accepted: false } => {
                Transition::noop(self.state, self.epoch)
            }
            ActivationEvent::CameraFailed { message } | ActivationEvent::Fault { message } => {
                self.enter_fault(message, now_ms)
            }
            ActivationEvent::ChordKeysChanged { down } => {
                self.chord_keys_down = down;
                Transition::noop(self.state, self.epoch)
            }
            _ => Transition::noop(self.state, self.epoch),
        }
    }

    fn handle_tracking(&mut self, event: ActivationEvent, now_ms: u64) -> Transition {
        if let Some(reason) = event.disarm_reason() {
            return self.start_disarm(reason, now_ms);
        }
        match event {
            ActivationEvent::FaceLost => {
                self.paused_at_ms = Some(now_ms);
                self.begin(
                    SessionState::Paused,
                    true,
                    vec![ActivationEffect::PausePointer, ActivationEffect::CancelIntents],
                    None,
                )
            }
            ActivationEvent::CameraFailed { message }
            | ActivationEvent::InjectorFailed { message }
            | ActivationEvent::Fault { message } => self.enter_fault(message, now_ms),
            ActivationEvent::ChordKeysChanged { down } => {
                self.chord_keys_down = down;
                Transition::noop(self.state, self.epoch)
            }
            _ => Transition::noop(self.state, self.epoch),
        }
    }

    fn handle_paused(&mut self, event: ActivationEvent, now_ms: u64) -> Transition {
        if let Some(reason) = event.disarm_reason() {
            return self.start_disarm(reason, now_ms);
        }
        match event {
            ActivationEvent::FaceReacquired => {
                self.tracking_started_ms = Some(now_ms);
                self.paused_at_ms = None;
                self.begin(
                    SessionState::Tracking,
                    true,
                    vec![ActivationEffect::ResumePointer, ActivationEffect::EnterTracking],
                    None,
                )
            }
            ActivationEvent::CameraFailed { message }
            | ActivationEvent::InjectorFailed { message }
            | ActivationEvent::Fault { message } => self.enter_fault(message, now_ms),
            ActivationEvent::Tick => {
                let timed_out = self
                    .paused_at_ms
                    .map(|since| now_ms.saturating_sub(since) >= self.timing.face_lost_disarm_ms)
                    .unwrap_or(false);
                if timed_out {
                    self.start_disarm(DisarmReason::FaceLostTimeout, now_ms)
                } else {
                    Transition::noop(self.state, self.epoch)
                }
            }
            ActivationEvent::ChordKeysChanged { down } => {
                self.chord_keys_down = down;
                Transition::noop(self.state, self.epoch)
            }
            _ => Transition::noop(self.state, self.epoch),
        }
    }

    fn handle_disarming(&mut self, event: ActivationEvent, _now_ms: u64) -> Transition {
        match event {
            ActivationEvent::CameraClosed => {
                self.reset_session_fields();
                self.begin(SessionState::Disarmed, true, vec![], None)
            }
            _ => Transition::noop(self.state, self.epoch),
        }
    }

    fn handle_fault(&mut self, event: ActivationEvent, _now_ms: u64) -> Transition {
        match event {
            ActivationEvent::FaultResolved => {
                self.reset_session_fields();
                self.fault_message = None;
                self.begin(SessionState::Disarmed, true, vec![], None)
            }
            _ => Transition::noop(self.state, self.epoch),
        }
    }

    // --- helpers ----------------------------------------------------------

    /// After a face lock, complete arming once the chord is released; route to
    /// calibration when no valid profile exists.
    fn maybe_complete_arming(&mut self, now_ms: u64) -> Option<Transition> {
        if self.state != SessionState::Arming || !self.face_locked || self.chord_keys_down {
            return None;
        }
        if self.calibration_valid {
            self.tracking_started_ms = Some(now_ms);
            self.paused_at_ms = None;
            Some(self.begin(
                SessionState::Tracking,
                true,
                vec![ActivationEffect::EnterTracking, ActivationEffect::ResumePointer],
                None,
            ))
        } else {
            Some(self.begin(
                SessionState::Calibrating,
                true,
                vec![ActivationEffect::ShowCalibration],
                None,
            ))
        }
    }

    fn start_disarm(&mut self, reason: DisarmReason, _now_ms: u64) -> Transition {
        if matches!(self.state, SessionState::Disarmed | SessionState::Disarming) {
            return Transition::noop(self.state, self.epoch);
        }
        self.reset_session_fields();
        let effects = vec![
            ActivationEffect::HideCalibration,
            ActivationEffect::CancelIntents,
            ActivationEffect::EnsureInjectorIdle,
            ActivationEffect::HideOverlay,
            ActivationEffect::StopInference,
            ActivationEffect::CloseCamera,
        ];
        self.begin(SessionState::Disarming, true, effects, Some(reason))
    }

    fn enter_fault(&mut self, message: String, _now_ms: u64) -> Transition {
        if self.state == SessionState::Fault {
            self.fault_message = Some(message);
            return Transition::noop(self.state, self.epoch);
        }
        self.reset_session_fields();
        self.fault_message = Some(message.clone());
        let effects = vec![
            ActivationEffect::HideCalibration,
            ActivationEffect::CancelIntents,
            ActivationEffect::EnsureInjectorIdle,
            ActivationEffect::HideOverlay,
            ActivationEffect::StopInference,
            ActivationEffect::CloseCamera,
            ActivationEffect::NotifyError(message),
        ];
        self.begin(SessionState::Fault, true, effects, None)
    }

    fn reset_session_fields(&mut self) {
        self.arm_started_ms = None;
        self.tracking_started_ms = None;
        self.paused_at_ms = None;
        self.face_locked = false;
        self.calibration_valid = false;
        self.chord_keys_down = false;
    }

    fn begin(
        &mut self,
        to: SessionState,
        bump_epoch: bool,
        mut effects: Vec<ActivationEffect>,
        disarm_reason: Option<DisarmReason>,
    ) -> Transition {
        let from = self.state;
        if bump_epoch {
            self.epoch = self.epoch.next();
        }
        self.state = to;
        effects.push(ActivationEffect::EmitState { state: to, epoch: self.epoch });
        Transition { from, to, epoch: self.epoch, effects, changed: from != to, disarm_reason }
    }
}

impl Default for ActivationFsm {
    fn default() -> Self {
        Self::new(ActivationTiming::default())
    }
}
