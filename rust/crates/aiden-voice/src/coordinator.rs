//! Global dictation lifecycle coordinator (`main/services/dictation-coordinator.ts`).
//!
//! Serializes hotkey press/release, pill cold-start readiness, voice resolution,
//! warm-up, watchdog timers, LLM cleanup, custom dictionary, paste delivery,
//! analytics reporting, and History recording.

use crate::budget::{MAX_TIMER_DELAY_MS, VoiceProviderResolution};
use crate::history::{
    DictationHistoryAudioPolicy, DictationHistoryOutcome, DictationHistoryPolicy, DictationHistoryProvider,
    DictationHistoryRetention, DictationHistoryStatus, dictation_history_capture,
};
use crate::history_store::{DictationHistoryRecord, ParsedDictationCapture};
use crate::operation_gate::transcription_budget_ms;
use crate::paste::{DictationCopiedReason, PasteDeliveryResult, PasteOutcome};
use crate::preferences::{DictationActivationMode, HYBRID_TAP_THRESHOLD_MS};
use crate::voice_check::VoiceResolutionCheck;

/// High-level stage of the dictation coordinator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationStage {
    /// No active dictation.
    Idle,
    /// Pill is opening / loading before recording begins.
    Starting,
    /// Microphone is recording.
    Recording,
    /// Recording stopped; waiting for transcription result.
    Transcribing,
    /// Running cleanup, dictionary, and paste delivery.
    Delivering,
}

/// Progress sub-stage reported by the pill during transcription.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationProgress {
    /// Finalizing transcription.
    Finalizing,
    /// Waiting for explicit Gemini fallback retry consent.
    FallbackConsent,
    /// Running fallback transcription.
    Fallback,
}

/// State broadcast to the dictation pill window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictationStatePayload {
    /// State name (`"recording"`, `"stopping"`, `"finalizing"`, `"fallback-consent"`, `"fallback"`,
    /// `"delivering"`, `"pasted"`, `"copied"`, `"error"`, `"cancelled"`).
    pub state: String,
    /// Operation id this update belongs to.
    pub operation_id: Option<String>,
    /// Optional user-facing message.
    pub message: Option<String>,
    /// Copy fallback reason when `state == "copied"`.
    pub reason: Option<DictationCopiedReason>,
    /// Resolved voice provider passed to the pill when recording starts.
    pub voice: Option<VoiceProviderResolution>,
    /// History audio capture policy passed to the pill when recording starts.
    pub history_capture: Option<DictationHistoryAudioPolicy>,
    /// Whether an error can be retried from the pill.
    pub retryable: bool,
    /// Whether a failed dictation was durably saved to History.
    pub saved_to_history: bool,
}

impl DictationStatePayload {
    fn simple(state: &str, operation_id: Option<String>) -> Self {
        Self {
            state: state.to_owned(),
            operation_id,
            message: None,
            reason: None,
            voice: None,
            history_capture: None,
            retryable: false,
            saved_to_history: false,
        }
    }
}

/// Milliseconds spent in each stage of one delivered dictation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictationTiming {
    /// Operation id.
    pub operation_id: String,
    /// Hotkey press until recording started.
    pub start_ms: u64,
    /// Recording until stop.
    pub speech_ms: u64,
    /// Stop until transcript arrived.
    pub transcribe_ms: u64,
    /// Transcript arrival until paste/copy finished.
    pub deliver_ms: u64,
    /// Delivery outcome.
    pub outcome: PasteOutcome,
}

/// Analytics event emitted when a dictation reaches the text field/clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceUsedEvent {
    /// Always `"dictation"`.
    pub mode: &'static str,
    /// `"local"` or `"cloud"`.
    pub engine: &'static str,
}

/// Message shown when checking the voice setup throws.
pub const VOICE_CHECK_FAILED_MESSAGE: &str =
    "Aiden couldn't check your voice setup. Open Settings → Voice & Speech → Voice and try again.";
/// Pill auto-hide delay after a pasted result (ms).
pub const RESULT_HIDE_DELAY_MS: u64 = 1_200;
const ERROR_HIDE_MIN_MS: u64 = 4_000;
const ERROR_HIDE_MAX_MS: u64 = 10_000;
const ERROR_HIDE_MS_PER_CHARACTER: u64 = 60;
/// Pill auto-hide delay for a Secure Input warning (ms).
pub const WARNING_HIDE_DELAY_MS: u64 = 4_000;
/// Pill auto-hide delay for a retryable failure (ms).
pub const RETRYABLE_ERROR_HIDE_MS: u64 = 10_000;
const MAX_TRANSCRIPT_LENGTH: usize = 100_000;
/// Grace window after hold-to-talk release before stopping (ms).
pub const HOLD_RELEASE_GRACE_MS: u64 = 50;
/// Default transcription watchdog before audio length is known (ms).
pub const TRANSCRIPTION_WATCHDOG_MS: u64 = 135_000;
const WATCHDOG_HEADROOM_MS: u64 = 10_000;
/// How long a failure waits for its History write before saying nothing was saved (ms).
pub const HISTORY_ACK_TIMEOUT_MS: u64 = 3_000;

/// Reading-speed-scaled hide delay for pill errors (4 s to 10 s).
#[must_use]
pub fn error_hide_delay_ms(message: &str) -> u64 {
    let scaled = (message.encode_utf16().count() as u64).saturating_mul(ERROR_HIDE_MS_PER_CHARACTER);
    scaled.clamp(ERROR_HIDE_MIN_MS, ERROR_HIDE_MAX_MS)
}

/// Last-resort transcription watchdog: longer of local and cloud budgets + 10 s headroom, capped at `MAX_TIMER_DELAY_MS`.
#[must_use]
pub fn transcription_watchdog_ms(audio_seconds: Option<f64>) -> u64 {
    let budget = transcription_budget_ms("local", audio_seconds).max(transcription_budget_ms("cloud", audio_seconds));
    budget.saturating_add(WATCHDOG_HEADROOM_MS).min(MAX_TIMER_DELAY_MS)
}

/// Timer kind managed by [`DictationCoordinator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoordinatorTimerKind {
    /// Auto-hide the pill window.
    Hide,
    /// Hold-to-talk release grace period.
    Release,
    /// Transcription watchdog.
    Watchdog,
    /// History write ack timeout on failure.
    HistoryAck,
}

/// Scheduled timer identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimerId(pub u64);

/// Scheduled timer record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledTimer {
    /// Unique timer id.
    pub id: TimerId,
    /// Purpose of this timer.
    pub kind: CoordinatorTimerKind,
    /// Delay in milliseconds.
    pub delay_ms: u64,
}

/// Result of recording a dictation to History.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryWriteResult {
    /// Written synchronously.
    Committed(bool),
    /// Pending asynchronously (will resolve via `on_history_ack` or timeout via `HistoryAck` timer).
    Pending,
}

/// Dependencies for [`DictationCoordinator`].
pub trait DictationCoordinatorDeps {
    /// Show the pill window. Returns `Ok(true)` if a new renderer document was created.
    ///
    /// # Errors
    /// Propagates window creation failures.
    fn show_pill(&mut self) -> Result<bool, String>;
    /// Load the pill hidden ahead of the first press. Returns `Ok(true)` if created.
    ///
    /// # Errors
    /// Propagates window creation failures.
    fn prepare_pill(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    /// Hide the pill window.
    fn hide_pill(&mut self);
    /// Destroy the pill window on dispose.
    fn destroy_pill(&mut self);
    /// Broadcast a state payload to the pill.
    fn broadcast(&mut self, payload: DictationStatePayload);
    /// Deliver the finished transcript. `None`: it takes its time elsewhere, and the host calls
    /// [`DictationCoordinator::pasted`] with the answer.
    fn paste(&mut self, operation_id: &str, text: &str) -> Option<Result<PasteDeliveryResult, String>>;
    /// Schedule a timer; returns its handle.
    fn set_timer(&mut self, kind: CoordinatorTimerKind, delay_ms: u64) -> TimerId;
    /// Cancel a previously scheduled timer.
    fn clear_timer(&mut self, id: TimerId);
    /// Log a non-fatal error.
    fn log_error(&mut self, message: &str, error: &str);
    /// Current clock in milliseconds.
    fn now(&self) -> u64;
    /// Resolve current activation mode (`Toggle`, `Hold`, `Hybrid`).
    fn get_activation_mode(&mut self) -> DictationActivationMode {
        DictationActivationMode::Toggle
    }
    /// Resolve voice provider before opening the microphone.
    ///
    /// # Errors
    /// Propagates provider check errors.
    fn resolve_voice(&mut self) -> Result<VoiceResolutionCheck, String> {
        Ok(VoiceResolutionCheck::Ready(VoiceProviderResolution::ReadyCloud { provider: "openai", automatic: true }))
    }
    /// Best-effort warm-up of the resolved model.
    fn warm_up(&mut self) {}
    /// Best-effort pre-delivery check (e.g. macOS Secure Input prefetch).
    fn prepare_delivery(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// Timing report for a delivered dictation.
    fn on_timing(&mut self, _timing: DictationTiming) {}
    /// Analytics report for a delivered dictation.
    fn on_analytics(&mut self, _event: VoiceUsedEvent) {}
    /// Apply user dictionary to the transcript.
    ///
    /// # Errors
    /// Propagates dictionary errors (coordinator falls back to unmodified text).
    fn apply_dictionary(&mut self, text: &str) -> Result<String, String> {
        Ok(text.to_owned())
    }
    /// Whether LLM cleanup is enabled.
    fn should_cleanup(&mut self) -> bool {
        false
    }
    /// Run optional LLM cleanup.
    ///
    /// # Errors
    /// Propagates cleanup errors (coordinator falls back to original text).
    fn cleanup_transcript(&mut self, text: &str) -> Result<String, String> {
        Ok(text.to_owned())
    }
    /// Whether desktop-owned release subscription (Linux portal) is available.
    fn has_desktop_release_watch(&self) -> bool {
        false
    }
    /// Start desktop-owned release subscription for `operation_id`. Returns `true` if active.
    fn start_desktop_release_watch(&mut self, _operation_id: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// macOS virtual key code for the dictation accelerator.
    fn get_hold_key_code(&mut self) -> Option<u8> {
        None
    }
    /// Start native macOS hold-to-talk key watch. Returns `Ok(true)` if started.
    ///
    /// # Errors
    /// Propagates watcher spawn errors.
    fn start_hold_watch(&mut self, _key_code: u8) -> Result<bool, String> {
        Ok(false)
    }
    /// Stop any active release/hold watcher.
    fn stop_hold_watch(&mut self) {}
    /// Read History policy once per press (`None` disables History recording).
    fn get_history_policy(&mut self) -> Option<DictationHistoryPolicy> {
        None
    }
    /// Persist one History record.
    ///
    /// # Errors
    /// Propagates write errors.
    fn record_history(&mut self, _record: DictationHistoryRecord) -> Result<HistoryWriteResult, String> {
        Ok(HistoryWriteResult::Committed(false))
    }
    /// Allocate a new History entry id.
    fn create_history_id(&mut self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
}

#[derive(Clone, Debug)]
struct LastFailure {
    operation_id: String,
    entry_id: String,
    voice: Option<VoiceProviderResolution>,
    duration_seconds: f64,
}

#[derive(Clone, Debug)]
struct PendingErrorAck {
    operation_id: String,
    entry_id: String,
    voice: Option<VoiceProviderResolution>,
    duration_seconds: f64,
    message: String,
}

/// A transcript on its way into the focused app.
struct Delivery {
    operation_id: String,
    /// Transcript arrival, for the timing.
    result_at: u64,
    transcript: String,
    raw_transcript: String,
    capture: Option<ParsedDictationCapture>,
}

/// What came in while a transcript was on its way (`enqueue`): it runs once that has landed.
enum Waiting {
    Press(u64),
    Release(Option<String>, u64),
    Stop,
    Cancel,
}

/// Serialized global dictation coordinator state machine.
pub struct DictationCoordinator<D> {
    deps: D,
    stage: DictationStage,
    pill_ready: bool,
    hide_timer: Option<TimerId>,
    release_timer: Option<TimerId>,
    watchdog_timer: Option<TimerId>,
    watchdog_operation_id: Option<String>,
    history_ack_timer: Option<TimerId>,
    pending_error_ack: Option<PendingErrorAck>,
    disposed: bool,
    hold_to_talk: bool,
    mode: DictationActivationMode,
    pressed_at: u64,
    hold_key_code: Option<u8>,
    hold_watch_active: bool,
    pending_release: bool,
    delivery: Option<Delivery>,
    waiting: Vec<Waiting>,
    operation_sequence: u64,
    operation_id: Option<String>,
    replay_on_ready: Option<DictationStatePayload>,
    voice: Option<VoiceProviderResolution>,
    recording_at: u64,
    stopped_at: u64,
    history_policy: Option<DictationHistoryPolicy>,
    history_entry_id: Option<String>,
    last_failure: Option<LastFailure>,
}

impl<D: DictationCoordinatorDeps> DictationCoordinator<D> {
    /// Construct a new coordinator over `deps`.
    #[must_use]
    pub const fn new(deps: D) -> Self {
        Self {
            deps,
            stage: DictationStage::Idle,
            pill_ready: false,
            hide_timer: None,
            release_timer: None,
            watchdog_timer: None,
            watchdog_operation_id: None,
            history_ack_timer: None,
            pending_error_ack: None,
            disposed: false,
            hold_to_talk: false,
            mode: DictationActivationMode::Toggle,
            pressed_at: 0,
            hold_key_code: None,
            hold_watch_active: false,
            pending_release: false,
            delivery: None,
            waiting: Vec::new(),
            operation_sequence: 0,
            operation_id: None,
            replay_on_ready: None,
            voice: None,
            recording_at: 0,
            stopped_at: 0,
            history_policy: None,
            history_entry_id: None,
            last_failure: None,
        }
    }

    /// Borrow dependencies.
    #[must_use]
    pub const fn deps(&self) -> &D {
        &self.deps
    }

    /// Mutably borrow dependencies.
    pub fn deps_mut(&mut self) -> &mut D {
        &mut self.deps
    }

    /// Current lifecycle stage.
    #[must_use]
    pub const fn current_stage(&self) -> DictationStage {
        self.stage
    }

    /// Current active operation id, if any.
    #[must_use]
    pub fn current_operation_id(&self) -> Option<&str> {
        self.operation_id.as_deref()
    }

    /// Activation mode frozen for the current (or most recent) operation.
    #[must_use]
    pub const fn current_mode(&self) -> DictationActivationMode {
        self.mode
    }

    fn history_enabled(&self) -> bool {
        self.voice.is_some() && self.history_policy.is_some_and(|p| p.retention != DictationHistoryRetention::Off)
    }

    fn broadcast_recording(&mut self, message: Option<&str>) {
        let history_capture =
            if self.history_enabled() { self.history_policy.and_then(dictation_history_capture) } else { None };
        let mut payload = DictationStatePayload::simple("recording", self.operation_id.clone());
        payload.message = message.map(str::to_owned);
        payload.voice = self.voice.clone();
        payload.history_capture = history_capture;
        self.deps.broadcast(payload);
    }

    fn clear_hide_timer(&mut self) {
        if let Some(id) = self.hide_timer.take() {
            self.deps.clear_timer(id);
        }
    }

    fn clear_release_timer(&mut self) {
        if let Some(id) = self.release_timer.take() {
            self.deps.clear_timer(id);
        }
    }

    fn clear_watchdog_timer(&mut self) {
        if let Some(id) = self.watchdog_timer.take() {
            self.deps.clear_timer(id);
        }
        self.watchdog_operation_id = None;
    }

    fn clear_history_ack_timer(&mut self) {
        if let Some(id) = self.history_ack_timer.take() {
            self.deps.clear_timer(id);
        }
    }

    fn arm_watchdog(&mut self, delay_ms: u64) {
        self.clear_watchdog_timer();
        let Some(op_id) = self.operation_id.clone() else { return };
        self.watchdog_operation_id = Some(op_id);
        self.watchdog_timer = Some(self.deps.set_timer(CoordinatorTimerKind::Watchdog, delay_ms));
    }

    fn end_hold_watch(&mut self) {
        if self.hold_watch_active {
            self.deps.stop_hold_watch();
        }
        self.hold_watch_active = false;
    }

    fn latch_hybrid_toggle(&mut self) -> bool {
        if self.mode != DictationActivationMode::Hybrid {
            return false;
        }
        self.hold_to_talk = false;
        if self.stage == DictationStage::Recording {
            self.broadcast_recording(Some("Press the shortcut again to stop."));
        }
        true
    }

    fn watches_from_press(&self) -> bool {
        self.deps.has_desktop_release_watch() || self.mode == DictationActivationMode::Hybrid
    }

    fn begin_hold_watch(&mut self) {
        self.end_hold_watch();
        if !self.hold_to_talk {
            return;
        }
        let op_id = self.operation_id.clone().unwrap_or_default();
        if self.deps.has_desktop_release_watch() {
            match self.deps.start_desktop_release_watch(&op_id) {
                Ok(active) => self.hold_watch_active = active,
                Err(err) => {
                    self.deps.log_error("Could not subscribe to desktop shortcut release.", &err);
                    self.hold_watch_active = false;
                }
            }
            return;
        }
        let Some(code) = self.hold_key_code else {
            self.latch_hybrid_toggle();
            return;
        };
        match self.deps.start_hold_watch(code) {
            Ok(true) => {
                self.hold_watch_active = true;
            }
            Ok(false) => {
                if !self.latch_hybrid_toggle() {
                    self.broadcast_recording(Some("Release monitoring unavailable — press again to stop."));
                }
            }
            Err(err) => {
                self.hold_watch_active = false;
                self.deps.log_error("Could not watch the dictation shortcut for release.", &err);
                if !self.latch_hybrid_toggle() {
                    self.broadcast_recording(Some("Release monitoring unavailable — press again to stop."));
                }
            }
        }
    }

    /// Called when a running hold-to-talk key watch dies unexpectedly after starting.
    pub fn on_hold_watch_failed(&mut self) {
        if self.disposed {
            return;
        }
        self.hold_watch_active = false;
        if !self.latch_hybrid_toggle() {
            self.broadcast_recording(Some("Release monitoring unavailable — press again to stop."));
        }
    }

    fn broadcast_error(&mut self, operation_id: Option<String>, message: &str) {
        let mut payload = DictationStatePayload::simple("error", operation_id);
        payload.message = Some(message.to_owned());
        self.deps.broadcast(payload);
        self.schedule_hide(error_hide_delay_ms(message));
    }

    fn schedule_hide(&mut self, delay_ms: u64) {
        self.clear_hide_timer();
        self.hide_timer = Some(self.deps.set_timer(CoordinatorTimerKind::Hide, delay_ms));
    }

    fn start_delivery_checks(&mut self) {
        if let Err(err) = self.deps.prepare_delivery() {
            self.deps.log_error("Could not prepare dictation delivery.", &err);
        }
    }

    fn stop_if_recording(&mut self) {
        if self.stage != DictationStage::Recording {
            return;
        }
        self.end_hold_watch();
        self.stage = DictationStage::Transcribing;
        self.stopped_at = self.deps.now();
        self.deps.broadcast(DictationStatePayload::simple("stopping", self.operation_id.clone()));
        self.arm_watchdog(TRANSCRIPTION_WATCHDOG_MS);
        self.start_delivery_checks();
    }

    fn mark_recording(&mut self) {
        self.stage = DictationStage::Recording;
        self.recording_at = self.deps.now();
        let msg = if self.mode == DictationActivationMode::Hybrid && !self.hold_to_talk {
            Some("Press the shortcut again to stop.")
        } else {
            None
        };
        self.broadcast_recording(msg);
    }

    fn show_setup_error(&mut self, message: &str) {
        let operation_id = self.operation_id.clone();
        match self.deps.show_pill() {
            Ok(created) => {
                if created {
                    self.pill_ready = false;
                }
            }
            Err(err) => {
                self.deps.log_error("Could not show the dictation pill.", &err);
            }
        }
        self.stage = DictationStage::Idle;
        self.operation_id = None;
        self.broadcast_error(operation_id.clone(), message);
        if !self.pill_ready {
            let mut replay = DictationStatePayload::simple("error", operation_id);
            replay.message = Some(message.to_owned());
            self.replay_on_ready = Some(replay);
        }
    }

    /// Preload the hidden pill ahead of the first press.
    pub fn prepare(&mut self) {
        if self.disposed || self.stage != DictationStage::Idle {
            return;
        }
        match self.deps.prepare_pill() {
            Ok(true) => self.pill_ready = false,
            Ok(false) => {}
            Err(err) => self.deps.log_error("Could not prepare the dictation pill.", &err),
        }
    }

    /// Hotkey press happening now.
    pub fn press(&mut self) {
        self.press_at(self.deps.now());
    }

    /// Hotkey press that reached the app at `pressed_at`, so a press that waited to be handled is
    /// still measured from the key-down.
    pub fn press_at(&mut self, pressed_at: u64) {
        if self.disposed {
            return;
        }
        if self.stage == DictationStage::Delivering {
            self.waiting.push(Waiting::Press(pressed_at));
            return;
        }
        self.clear_hide_timer();
        self.clear_release_timer();
        match self.stage {
            DictationStage::Idle => {
                self.replay_on_ready = None;
                self.voice = None;
                self.last_failure = None;
                self.history_entry_id = None;
                self.mode = self.deps.get_activation_mode();
                self.hold_to_talk = self.mode != DictationActivationMode::Toggle;
                self.hold_key_code = self.deps.get_hold_key_code();
                self.history_policy = self.deps.get_history_policy();
                self.pending_release = false;
                self.pressed_at = pressed_at;
                self.operation_sequence += 1;
                self.operation_id = Some(format!("{}-{}", self.deps.now(), self.operation_sequence));
                if self.watches_from_press() {
                    self.begin_hold_watch();
                }
                let check = match self.deps.resolve_voice() {
                    Ok(c) => c,
                    Err(err) => {
                        self.deps.log_error("Could not resolve the voice provider.", &err);
                        VoiceResolutionCheck::NeedsSetup(VOICE_CHECK_FAILED_MESSAGE.into())
                    }
                };
                match check {
                    VoiceResolutionCheck::NeedsSetup(msg) => {
                        self.end_hold_watch();
                        self.show_setup_error(&msg);
                        return;
                    }
                    VoiceResolutionCheck::Ready(voice) => {
                        self.voice = Some(voice);
                    }
                }
                self.stage = DictationStage::Starting;
                self.deps.warm_up();
                match self.deps.show_pill() {
                    Ok(created) => {
                        if created {
                            self.pill_ready = false;
                        }
                    }
                    Err(err) => {
                        self.end_hold_watch();
                        self.stage = DictationStage::Idle;
                        self.operation_id = None;
                        self.deps.log_error("Could not show the dictation pill.", &err);
                        return;
                    }
                }
                if self.stage == DictationStage::Starting && self.pill_ready {
                    self.mark_recording();
                    if !self.watches_from_press() {
                        self.begin_hold_watch();
                    }
                    if self.pending_release {
                        self.stop_if_recording();
                    }
                }
            }
            DictationStage::Starting => {
                if self.mode == DictationActivationMode::Hybrid && self.hold_to_talk && self.hold_watch_active {
                    return;
                }
                self.pending_release = true;
            }
            DictationStage::Recording => {
                if self.hold_to_talk && self.hold_watch_active {
                    return;
                }
                self.stop_if_recording();
            }
            DictationStage::Transcribing => {
                let op_id = self.operation_id.take();
                self.stage = DictationStage::Idle;
                self.pending_release = false;
                self.clear_watchdog_timer();
                self.end_hold_watch();
                self.deps.broadcast(DictationStatePayload::simple("cancelled", op_id));
                self.deps.hide_pill();
            }
            DictationStage::Delivering => {}
        }
    }

    /// Hold-to-talk key release happening now.
    pub fn release(&mut self, expected_operation_id: Option<&str>) {
        self.release_at(expected_operation_id, self.deps.now());
    }

    /// Hold-to-talk key release that reached the app at `released_at`: starting the microphone may
    /// have held it up, and a tap must not read as a hold then.
    pub fn release_at(&mut self, expected_operation_id: Option<&str>, released_at: u64) {
        if self.disposed {
            return;
        }
        if self.stage == DictationStage::Delivering {
            self.waiting.push(Waiting::Release(expected_operation_id.map(str::to_owned), released_at));
            return;
        }
        if let Some(expected) = expected_operation_id
            && self.operation_id.as_deref() != Some(expected)
        {
            return;
        }
        if !self.hold_to_talk {
            return;
        }
        if self.mode == DictationActivationMode::Hybrid
            && matches!(self.stage, DictationStage::Starting | DictationStage::Recording)
            && released_at.saturating_sub(self.pressed_at) < HYBRID_TAP_THRESHOLD_MS
        {
            self.end_hold_watch();
            self.hold_to_talk = false;
            return;
        }
        if self.stage == DictationStage::Starting {
            self.pending_release = true;
            return;
        }
        if self.stage != DictationStage::Recording {
            return;
        }
        self.clear_release_timer();
        self.end_hold_watch();
        self.release_timer = Some(self.deps.set_timer(CoordinatorTimerKind::Release, HOLD_RELEASE_GRACE_MS));
    }

    /// Silence detector or explicit stop while recording.
    pub fn stop_recording(&mut self) {
        if self.disposed {
            return;
        }
        if self.stage == DictationStage::Delivering {
            self.waiting.push(Waiting::Stop);
            return;
        }
        self.clear_release_timer();
        self.stop_if_recording();
    }

    /// Pill renderer reported ready.
    pub fn ready(&mut self) {
        if self.disposed {
            return;
        }
        self.pill_ready = true;
        if let Some(replay) = self.replay_on_ready.take()
            && self.stage == DictationStage::Idle
            && let Some(msg) = replay.message.as_deref()
        {
            self.broadcast_error(replay.operation_id, msg);
            return;
        }
        if self.stage == DictationStage::Starting {
            self.mark_recording();
            if !self.watches_from_press() {
                self.begin_hold_watch();
            }
            if self.pending_release {
                self.stop_if_recording();
            }
        }
    }

    /// Transcription progress update from the pill.
    pub fn progress(&mut self, kind: DictationProgress, operation_id: &str, audio_seconds: Option<f64>) {
        if self.disposed
            || self.stage != DictationStage::Transcribing
            || self.operation_id.as_deref() != Some(operation_id)
        {
            return;
        }
        if let Some(secs) = audio_seconds
            && secs.is_finite()
            && secs >= 0.0
        {
            self.arm_watchdog(transcription_watchdog_ms(Some(secs)));
        }
        let state = match kind {
            DictationProgress::Finalizing => "finalizing",
            DictationProgress::FallbackConsent => "fallback-consent",
            DictationProgress::Fallback => "fallback",
        };
        self.deps.broadcast(DictationStatePayload::simple(state, Some(operation_id.to_owned())));
    }

    fn save_history(
        &mut self,
        status: DictationHistoryStatus,
        text: &str,
        raw_text: Option<&str>,
        error: Option<&str>,
        outcome: Option<DictationHistoryOutcome>,
        capture: Option<ParsedDictationCapture>,
    ) -> Option<(String, HistoryWriteResult)> {
        let voice = self.voice.clone()?;
        let entry_id = self.history_entry_id.take();
        if !self.history_enabled() {
            return None;
        }
        let id = entry_id.unwrap_or_else(|| self.deps.create_history_id());
        let (provider, model_id) = match &voice {
            VoiceProviderResolution::ReadyLocal { model_id, .. } => {
                (DictationHistoryProvider::Local, Some(model_id.clone()))
            }
            VoiceProviderResolution::ReadyCloud { provider: "openai", .. } => {
                (DictationHistoryProvider::Openai, capture.as_ref().and_then(|c| c.model_id.clone()))
            }
            VoiceProviderResolution::ReadyCloud { .. } => {
                (DictationHistoryProvider::Gemini, capture.as_ref().and_then(|c| c.model_id.clone()))
            }
            VoiceProviderResolution::NeedsSetup { .. } => return None,
        };
        let record = DictationHistoryRecord {
            id: id.clone(),
            status,
            text: text.to_owned(),
            raw_text: raw_text.map(str::to_owned),
            error: error.map(str::to_owned),
            provider,
            model_id,
            duration_seconds: capture.as_ref().map_or(0.0, |c| c.duration_seconds),
            outcome,
            audio: capture.and_then(|c| c.audio),
        };
        match self.deps.record_history(record) {
            Ok(res) => Some((id, res)),
            Err(err) => {
                self.deps.log_error("Could not save the dictation to History.", &err);
                None
            }
        }
    }

    /// Deliver a finished transcription result from the pill.
    pub fn result(&mut self, value: &str, operation_id: &str, capture: Option<ParsedDictationCapture>) {
        if self.disposed
            || self.stage != DictationStage::Transcribing
            || self.operation_id.as_deref() != Some(operation_id)
        {
            return;
        }
        self.clear_watchdog_timer();
        self.stage = DictationStage::Delivering;
        let result_at = self.deps.now();
        self.deps.broadcast(DictationStatePayload::simple("delivering", Some(operation_id.to_owned())));
        self.end_hold_watch();
        self.pending_release = false;

        let mut transcript: String = value.trim().chars().take(MAX_TRANSCRIPT_LENGTH).collect();
        if transcript.is_empty() {
            self.history_entry_id = None;
            self.stage = DictationStage::Idle;
            self.operation_id = None;
            self.broadcast_error(Some(operation_id.to_owned()), "No speech detected.");
            return;
        }
        let raw_transcript = transcript.clone();
        self.start_delivery_checks();
        if self.deps.should_cleanup() {
            match self.deps.cleanup_transcript(&transcript) {
                Ok(cleaned) => {
                    let trimmed = cleaned.trim();
                    if !trimmed.is_empty() {
                        transcript = trimmed.chars().take(MAX_TRANSCRIPT_LENGTH).collect();
                    }
                }
                Err(err) => {
                    self.deps.log_error("Dictation cleanup failed; using the original transcript.", &err);
                }
            }
        }
        match self.deps.apply_dictionary(&transcript) {
            Ok(corrected) => {
                let trimmed = corrected.trim();
                if !trimmed.is_empty() {
                    transcript = trimmed.chars().take(MAX_TRANSCRIPT_LENGTH).collect();
                }
            }
            Err(err) => {
                self.deps.log_error("Dictation dictionary failed; using the unmodified transcript.", &err);
            }
        }

        let answer = self.deps.paste(operation_id, &transcript);
        let operation_id = operation_id.to_owned();
        self.delivery = Some(Delivery { operation_id, result_at, transcript, raw_transcript, capture });
        if let Some(answer) = answer {
            self.land(answer);
        }
    }

    /// The answer to a [`DictationCoordinatorDeps::paste`] that took its time.
    pub fn pasted(&mut self, operation_id: &str, answer: Result<PasteDeliveryResult, String>) {
        if !self.disposed && self.delivery.as_ref().is_some_and(|delivery| delivery.operation_id == operation_id) {
            self.land(answer);
        }
    }

    fn land(&mut self, answer: Result<PasteDeliveryResult, String>) {
        let Some(delivery) = self.delivery.take() else { return };
        let Delivery { operation_id, result_at, transcript, raw_transcript, capture } = delivery;
        match answer {
            Ok(paste_result) => {
                let outcome = paste_result.outcome;
                let reason = paste_result.reason;
                self.stage = DictationStage::Idle;
                self.operation_id = None;
                if let Some(voice) = &self.voice {
                    let engine =
                        if matches!(voice, VoiceProviderResolution::ReadyLocal { .. }) { "local" } else { "cloud" };
                    self.deps.on_analytics(VoiceUsedEvent { mode: "dictation", engine });
                }
                let now = self.deps.now();
                self.deps.on_timing(DictationTiming {
                    operation_id: operation_id.clone(),
                    start_ms: self.recording_at.saturating_sub(self.pressed_at),
                    speech_ms: self.stopped_at.saturating_sub(self.recording_at),
                    transcribe_ms: result_at.saturating_sub(self.stopped_at),
                    deliver_ms: now.saturating_sub(result_at),
                    outcome,
                });
                let state_str = if outcome == PasteOutcome::Pasted { "pasted" } else { "copied" };
                let mut payload = DictationStatePayload::simple(state_str, Some(operation_id.clone()));
                payload.reason = reason;
                payload.message = paste_result.message;
                self.deps.broadcast(payload);
                let delay = if reason == Some(DictationCopiedReason::SecureInput) {
                    WARNING_HIDE_DELAY_MS
                } else {
                    RESULT_HIDE_DELAY_MS
                };
                self.schedule_hide(delay);
                let hist_outcome = if outcome == PasteOutcome::Pasted {
                    DictationHistoryOutcome::Pasted
                } else {
                    DictationHistoryOutcome::Copied
                };
                let _ = self.save_history(
                    DictationHistoryStatus::Completed,
                    &transcript,
                    Some(&raw_transcript),
                    None,
                    Some(hist_outcome),
                    capture,
                );
            }
            Err(err) => {
                self.stage = DictationStage::Idle;
                self.operation_id = None;
                self.deps.log_error("Dictation delivery failed.", &err);
                let msg = if err.trim().is_empty() { "Dictation failed." } else { err.trim() };
                self.broadcast_error(Some(operation_id.clone()), msg);
                let _ = self.save_history(
                    DictationHistoryStatus::Failed,
                    "",
                    Some(&raw_transcript),
                    Some(msg),
                    None,
                    capture,
                );
            }
        }
        for waiting in std::mem::take(&mut self.waiting) {
            match waiting {
                Waiting::Press(at) => self.press_at(at),
                Waiting::Release(operation_id, at) => self.release_at(operation_id.as_deref(), at),
                Waiting::Stop => self.stop_recording(),
                Waiting::Cancel => self.cancel(),
            }
        }
    }

    fn finish_retryable_error(&mut self, ack: PendingErrorAck, saved_to_history: bool) {
        self.last_failure = Some(LastFailure {
            operation_id: ack.operation_id.clone(),
            entry_id: ack.entry_id,
            voice: ack.voice,
            duration_seconds: ack.duration_seconds,
        });
        let mut payload = DictationStatePayload::simple("error", Some(ack.operation_id));
        payload.message = Some(ack.message.clone());
        payload.retryable = true;
        payload.saved_to_history = saved_to_history;
        self.deps.broadcast(payload);
        self.schedule_hide(RETRYABLE_ERROR_HIDE_MS.max(error_hide_delay_ms(&ack.message)));
    }

    /// Report a failure from the pill.
    pub fn error(&mut self, value: &str, operation_id: &str, capture: Option<ParsedDictationCapture>) {
        // The answer of a transcript on its way ends its operation.
        if self.disposed
            || matches!(self.stage, DictationStage::Idle | DictationStage::Delivering)
            || self.operation_id.as_deref() != Some(operation_id)
        {
            return;
        }
        self.clear_watchdog_timer();
        self.stage = DictationStage::Idle;
        self.operation_id = None;
        self.pending_release = false;
        self.end_hold_watch();
        let message = if value.trim().is_empty() { "Dictation failed." } else { value.trim() };
        let Some(parsed) = capture.filter(|c| c.duration_seconds > 0.0) else {
            self.history_entry_id = None;
            self.broadcast_error(Some(operation_id.to_owned()), message);
            return;
        };
        let duration_seconds = parsed.duration_seconds;
        let voice = self.voice.clone();
        let saved = self.save_history(DictationHistoryStatus::Failed, "", None, Some(message), None, Some(parsed));
        let (entry_id, write_result) = match saved {
            Some((id, res)) => (id, res),
            None => (self.deps.create_history_id(), HistoryWriteResult::Committed(false)),
        };
        let ack = PendingErrorAck {
            operation_id: operation_id.to_owned(),
            entry_id,
            voice,
            duration_seconds,
            message: message.to_owned(),
        };
        match write_result {
            HistoryWriteResult::Committed(written) => self.finish_retryable_error(ack, written),
            HistoryWriteResult::Pending => {
                self.pending_error_ack = Some(ack);
                self.clear_history_ack_timer();
                self.history_ack_timer =
                    Some(self.deps.set_timer(CoordinatorTimerKind::HistoryAck, HISTORY_ACK_TIMEOUT_MS));
            }
        }
    }

    /// Complete an asynchronous History write for a failed dictation.
    pub fn on_history_ack(&mut self, committed: bool) {
        self.clear_history_ack_timer();
        if let Some(ack) = self.pending_error_ack.take() {
            self.finish_retryable_error(ack, committed);
        }
    }

    /// Pill Retry after a retryable failure. Returns the new operation id, or `None`.
    pub fn retry(&mut self, previous_operation_id: &str) -> Option<String> {
        if self.disposed || self.stage != DictationStage::Idle {
            return None;
        }
        let failure = self.last_failure.as_ref()?;
        if failure.operation_id != previous_operation_id {
            return None;
        }
        let failure = self.last_failure.take()?;
        self.clear_hide_timer();
        self.clear_release_timer();
        self.end_hold_watch();
        self.hold_to_talk = false;
        self.pending_release = false;
        self.replay_on_ready = None;
        self.voice = failure.voice;
        self.history_entry_id = Some(failure.entry_id);
        self.operation_sequence += 1;
        let new_op = format!("{}-{}", self.deps.now(), self.operation_sequence);
        self.operation_id = Some(new_op.clone());
        self.pressed_at = self.deps.now();
        self.recording_at = self.pressed_at;
        self.stopped_at = self.pressed_at;
        self.stage = DictationStage::Transcribing;
        self.arm_watchdog(transcription_watchdog_ms(Some(failure.duration_seconds)));
        self.start_delivery_checks();
        self.deps.broadcast(DictationStatePayload::simple("finalizing", Some(new_op.clone())));
        Some(new_op)
    }

    /// Cancel an active dictation or dismiss a retryable error pill.
    pub fn cancel(&mut self) {
        if self.disposed {
            return;
        }
        if self.stage == DictationStage::Delivering {
            self.waiting.push(Waiting::Cancel);
            return;
        }
        if self.stage == DictationStage::Idle {
            if self.last_failure.is_none() {
                return;
            }
            self.last_failure = None;
            self.clear_hide_timer();
            self.deps.hide_pill();
            return;
        }
        let op_id = self.operation_id.take();
        self.stage = DictationStage::Idle;
        self.pending_release = false;
        self.clear_hide_timer();
        self.clear_release_timer();
        self.clear_watchdog_timer();
        self.end_hold_watch();
        self.deps.broadcast(DictationStatePayload::simple("cancelled", op_id));
        self.deps.hide_pill();
    }

    /// Fire a previously scheduled timer by its [`TimerId`].
    pub fn fire_timer(&mut self, id: TimerId) {
        if self.disposed {
            return;
        }
        if self.hide_timer == Some(id) {
            self.hide_timer = None;
            if self.stage == DictationStage::Idle {
                self.deps.hide_pill();
            }
        } else if self.release_timer == Some(id) {
            self.release_timer = None;
            if self.hold_to_talk {
                self.stop_if_recording();
            }
        } else if self.watchdog_timer == Some(id) {
            self.watchdog_timer = None;
            let op_id = self.watchdog_operation_id.take();
            if self.stage == DictationStage::Transcribing && self.operation_id == op_id {
                self.stage = DictationStage::Idle;
                self.operation_id = None;
                self.broadcast_error(
                    op_id,
                    "Transcription took too long. Your recording was stopped safely; try again.",
                );
            }
        } else if self.history_ack_timer == Some(id) {
            self.history_ack_timer = None;
            if let Some(ack) = self.pending_error_ack.take() {
                self.finish_retryable_error(ack, false);
            }
        }
    }

    /// Dispose the coordinator and destroy the pill window.
    pub fn dispose(&mut self) {
        self.disposed = true;
        self.clear_hide_timer();
        self.clear_release_timer();
        self.clear_watchdog_timer();
        self.clear_history_ack_timer();
        self.end_hold_watch();
        self.stage = DictationStage::Idle;
        self.deps.destroy_pill();
    }
}
