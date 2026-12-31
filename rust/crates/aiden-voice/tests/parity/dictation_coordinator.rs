//! port-of: main/services/dictation-coordinator.test.ts

use aiden_voice::budget::{MAX_TIMER_DELAY_MS, VoiceProviderResolution};
use aiden_voice::coordinator::{
    CoordinatorTimerKind, DictationCoordinator, DictationCoordinatorDeps, DictationProgress, DictationStage,
    DictationStatePayload, DictationTiming, HISTORY_ACK_TIMEOUT_MS, HOLD_RELEASE_GRACE_MS, RETRYABLE_ERROR_HIDE_MS,
    ScheduledTimer, TRANSCRIPTION_WATCHDOG_MS, TimerId, VOICE_CHECK_FAILED_MESSAGE, VoiceUsedEvent,
    WARNING_HIDE_DELAY_MS, error_hide_delay_ms, transcription_watchdog_ms,
};
use aiden_voice::history::{
    DictationHistoryAudioPolicy, DictationHistoryOutcome, DictationHistoryPolicy, DictationHistoryProvider,
    DictationHistoryRetention, DictationHistoryStatus,
};
use aiden_voice::history_store::{DictationHistoryRecord, ParsedDictationCapture};
use aiden_voice::paste::{DictationCopiedReason, PasteDeliveryResult, PasteOutcome};
use aiden_voice::preferences::{DictationActivationMode, HYBRID_TAP_THRESHOLD_MS};
use aiden_voice::voice_check::VoiceResolutionCheck;

struct FakeCoordinatorDeps {
    now: u64,
    next_timer: u64,
    timers: Vec<ScheduledTimer>,
    broadcasts: Vec<DictationStatePayload>,
    pasted: Vec<String>,
    hidden: usize,
    destroyed: usize,
    logs: Vec<String>,
    warmups: usize,
    prepare_deliveries: usize,
    timings: Vec<DictationTiming>,
    analytics: Vec<VoiceUsedEvent>,
    history_records: Vec<DictationHistoryRecord>,
    next_history_id: usize,
    pill_created: bool,
    prepare_creates_pill: bool,
    activation_mode: DictationActivationMode,
    hold_key_code: Option<u8>,
    has_desktop_release: bool,
    desktop_release_active: bool,
    hold_watch_result: Result<bool, String>,
    hold_watch_starts: usize,
    hold_watch_stops: usize,
    voice_result: Result<VoiceResolutionCheck, String>,
    should_cleanup: bool,
    cleanup_result: Option<Result<String, String>>,
    dictionary_result: Option<Result<String, String>>,
    paste_result: Result<PasteDeliveryResult, String>,
    /// The answer lands later, through `pasted`.
    paste_held: bool,
    prepare_delivery_fails: bool,
    history_policy: Option<DictationHistoryPolicy>,
    history_write_result: Result<aiden_voice::coordinator::HistoryWriteResult, String>,
    on_paste_advance_ms: u64,
}

impl FakeCoordinatorDeps {
    fn new() -> Self {
        Self {
            now: 1_000,
            next_timer: 1,
            timers: Vec::new(),
            broadcasts: Vec::new(),
            pasted: Vec::new(),
            hidden: 0,
            destroyed: 0,
            logs: Vec::new(),
            warmups: 0,
            prepare_deliveries: 0,
            timings: Vec::new(),
            analytics: Vec::new(),
            history_records: Vec::new(),
            next_history_id: 1,
            pill_created: true,
            prepare_creates_pill: true,
            activation_mode: DictationActivationMode::Toggle,
            hold_key_code: Some(0x02),
            has_desktop_release: false,
            desktop_release_active: true,
            hold_watch_result: Ok(true),
            hold_watch_starts: 0,
            hold_watch_stops: 0,
            voice_result: Ok(VoiceResolutionCheck::Ready(VoiceProviderResolution::ReadyCloud {
                provider: "openai",
                automatic: true,
            })),
            should_cleanup: false,
            cleanup_result: None,
            dictionary_result: None,
            paste_result: Ok(PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None }),
            paste_held: false,
            prepare_delivery_fails: false,
            history_policy: None,
            history_write_result: Ok(aiden_voice::coordinator::HistoryWriteResult::Committed(true)),
            on_paste_advance_ms: 0,
        }
    }

    fn states(&self) -> Vec<&str> {
        self.broadcasts.iter().map(|b| b.state.as_str()).collect()
    }

    fn last_timer(&self, kind: CoordinatorTimerKind) -> Option<ScheduledTimer> {
        self.timers.iter().rev().find(|t| t.kind == kind).copied()
    }
}

impl DictationCoordinatorDeps for FakeCoordinatorDeps {
    fn show_pill(&mut self) -> Result<bool, String> {
        let created = self.pill_created;
        self.pill_created = false;
        Ok(created)
    }
    fn prepare_pill(&mut self) -> Result<bool, String> {
        let created = self.prepare_creates_pill;
        self.prepare_creates_pill = false;
        self.pill_created = false;
        Ok(created)
    }
    fn hide_pill(&mut self) {
        self.hidden += 1;
    }
    fn destroy_pill(&mut self) {
        self.destroyed += 1;
    }
    fn broadcast(&mut self, payload: DictationStatePayload) {
        self.broadcasts.push(payload);
    }
    fn paste(&mut self, _operation_id: &str, text: &str) -> Option<Result<PasteDeliveryResult, String>> {
        self.pasted.push(text.to_owned());
        self.now += self.on_paste_advance_ms;
        (!self.paste_held).then(|| self.paste_result.clone())
    }
    fn set_timer(&mut self, kind: CoordinatorTimerKind, delay_ms: u64) -> TimerId {
        let id = TimerId(self.next_timer);
        self.next_timer += 1;
        self.timers.push(ScheduledTimer { id, kind, delay_ms });
        id
    }
    fn clear_timer(&mut self, id: TimerId) {
        self.timers.retain(|t| t.id != id);
    }
    fn log_error(&mut self, message: &str, error: &str) {
        self.logs.push(format!("{message}: {error}"));
    }
    fn now(&self) -> u64 {
        self.now
    }
    fn get_activation_mode(&mut self) -> DictationActivationMode {
        self.activation_mode
    }
    fn resolve_voice(&mut self) -> Result<VoiceResolutionCheck, String> {
        self.voice_result.clone()
    }
    fn warm_up(&mut self) {
        self.warmups += 1;
    }
    fn prepare_delivery(&mut self) -> Result<(), String> {
        self.prepare_deliveries += 1;
        if self.prepare_delivery_fails { Err("probe failed".into()) } else { Ok(()) }
    }
    fn on_timing(&mut self, timing: DictationTiming) {
        self.timings.push(timing);
    }
    fn on_analytics(&mut self, event: VoiceUsedEvent) {
        self.analytics.push(event);
    }
    fn apply_dictionary(&mut self, text: &str) -> Result<String, String> {
        match &self.dictionary_result {
            Some(res) => res.clone(),
            None => Ok(text.to_owned()),
        }
    }
    fn should_cleanup(&mut self) -> bool {
        self.should_cleanup
    }
    fn cleanup_transcript(&mut self, text: &str) -> Result<String, String> {
        match &self.cleanup_result {
            Some(res) => res.clone(),
            None => Ok(text.to_owned()),
        }
    }
    fn has_desktop_release_watch(&self) -> bool {
        self.has_desktop_release
    }
    fn start_desktop_release_watch(&mut self, _operation_id: &str) -> Result<bool, String> {
        self.hold_watch_starts += 1;
        Ok(self.desktop_release_active)
    }
    fn get_hold_key_code(&mut self) -> Option<u8> {
        self.hold_key_code
    }
    fn start_hold_watch(&mut self, _key_code: u8) -> Result<bool, String> {
        self.hold_watch_starts += 1;
        self.hold_watch_result.clone()
    }
    fn stop_hold_watch(&mut self) {
        self.hold_watch_stops += 1;
    }
    fn get_history_policy(&mut self) -> Option<DictationHistoryPolicy> {
        self.history_policy
    }
    fn record_history(
        &mut self,
        record: DictationHistoryRecord,
    ) -> Result<aiden_voice::coordinator::HistoryWriteResult, String> {
        self.history_records.push(record);
        self.history_write_result.clone()
    }
    fn create_history_id(&mut self) -> String {
        let id = format!("hist-{}", self.next_history_id);
        self.next_history_id += 1;
        id
    }
}

fn coord() -> DictationCoordinator<FakeCoordinatorDeps> {
    DictationCoordinator::new(FakeCoordinatorDeps::new())
}

fn capture(secs: f64) -> ParsedDictationCapture {
    ParsedDictationCapture { duration_seconds: secs, model_id: None, audio: None }
}

/// ts: a second toggle press during cold pill startup is latched as stop
#[test]
fn second_toggle_press_during_cold_pill_startup_is_latched_as_stop() {
    let mut c = coord();
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Starting);
    c.press();
    c.ready();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
    assert_eq!(c.deps().states(), vec!["recording", "stopping"]);
}

/// ts: duplicate pill ready messages start one recorder only
#[test]
fn duplicate_pill_ready_messages_start_one_recorder_only() {
    let mut c = coord();
    c.press();
    c.ready();
    c.ready();
    assert_eq!(c.deps().states(), vec!["recording"]);
}

/// ts: a new hotkey waits for transcript delivery before starting another recording
#[test]
fn new_hotkey_waits_for_transcript_delivery_before_starting_another_recording() {
    let mut c = coord();
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("hello", &op, None);
    assert_eq!(c.deps().pasted, vec!["hello"]);
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: a hotkey cancels a stuck transcription and ignores its late result
#[test]
fn hotkey_cancels_stuck_transcription_and_ignores_late_result() {
    let mut c = coord();
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Idle);
    assert_eq!(c.deps().hidden, 1);
    c.result("late words", &op, None);
    assert!(c.deps().pasted.is_empty());
}

/// ts: hold-to-talk release stops recording after the grace window
#[test]
fn hold_to_talk_release_stops_recording_after_grace_window() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.press();
    c.ready();
    c.release(None);
    assert_eq!(c.current_stage(), DictationStage::Recording);
    let timer = c.deps().last_timer(CoordinatorTimerKind::Release).unwrap();
    assert_eq!(timer.delay_ms, HOLD_RELEASE_GRACE_MS);
    c.fire_timer(timer.id);
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: hold-to-talk falls back to press-to-stop when the key watch cannot start
#[test]
fn hold_to_talk_falls_back_when_key_watch_cannot_start() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.deps_mut().hold_watch_result = Ok(false);
    c.press();
    c.ready();
    assert!(c.deps().broadcasts.last().unwrap().message.as_deref().unwrap().contains("Release monitoring unavailable"));
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: hold-to-talk falls back to press-to-stop when the key watch dies after start
#[test]
fn hold_to_talk_falls_back_when_key_watch_dies_after_start() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.press();
    c.ready();
    c.on_hold_watch_failed();
    assert!(c.deps().broadcasts.last().unwrap().message.as_deref().unwrap().contains("Release monitoring unavailable"));
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: hold-to-talk falls back to press-to-stop when the key watch throws
#[test]
fn hold_to_talk_falls_back_when_key_watch_throws() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.deps_mut().hold_watch_result = Err("boom".into());
    c.press();
    c.ready();
    assert!(!c.deps().logs.is_empty());
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: hold-to-talk re-press during the release grace window still stops recording
#[test]
fn hold_to_talk_re_press_during_release_grace_window_still_stops_recording() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.press();
    c.ready();
    c.release(None);
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: hold-to-talk repeats do not stop while the key watch is active
#[test]
fn hold_to_talk_repeats_do_not_stop_while_key_watch_is_active() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.press();
    c.ready();
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: silence stop ends an in-progress recording
#[test]
fn silence_stop_ends_in_progress_recording() {
    let mut c = coord();
    c.press();
    c.ready();
    c.stop_recording();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: cleanup failures still paste the original transcript
#[test]
fn cleanup_failures_still_paste_original_transcript() {
    let mut c = coord();
    c.deps_mut().should_cleanup = true;
    c.deps_mut().cleanup_result = Err("timeout".into()).into();
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("um hello", &op, None);
    assert_eq!(c.deps().pasted, vec!["um hello"]);
    assert!(!c.deps().logs.is_empty());
}

/// ts: a Secure Input copy result reaches the pill and lingers longer than a paste
#[test]
fn secure_input_copy_result_reaches_pill_and_lingers_longer_than_paste() {
    let mut c = coord();
    c.deps_mut().paste_result = Ok(PasteDeliveryResult {
        outcome: PasteOutcome::Copied,
        reason: Some(DictationCopiedReason::SecureInput),
        message: Some("Transcript copied — press ⌘V to paste.".into()),
    });
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("secret", &op, None);
    let last = c.deps().broadcasts.last().unwrap();
    assert_eq!(last.state, "copied");
    assert_eq!(last.reason, Some(DictationCopiedReason::SecureInput));
    assert_eq!(c.deps().last_timer(CoordinatorTimerKind::Hide).unwrap().delay_ms, WARNING_HIDE_DELAY_MS);
}

/// ts: pill errors stay up long enough to read, longer for longer guidance
#[test]
fn pill_errors_stay_up_long_enough_to_read_longer_for_longer_guidance() {
    assert_eq!(error_hide_delay_ms("No speech."), 4_000);
    assert!(error_hide_delay_ms("A".repeat(120).as_str()) > 4_000);
    assert_eq!(error_hide_delay_ms("A".repeat(500).as_str()), 10_000);
}

/// ts: hold release during cold startup is latched and stops after ready
#[test]
fn hold_release_during_cold_startup_is_latched_and_stops_after_ready() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.press();
    c.release(None);
    c.ready();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: interaction mode is frozen until the active recording finishes
#[test]
fn interaction_mode_is_frozen_until_active_recording_finishes() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.press();
    c.ready();
    c.deps_mut().activation_mode = DictationActivationMode::Toggle;
    assert_eq!(c.current_mode(), DictationActivationMode::Hold);
    c.release(None);
    let timer = c.deps().last_timer(CoordinatorTimerKind::Release).unwrap();
    c.fire_timer(timer.id);
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: transcription watchdog always produces a terminal error
#[test]
fn transcription_watchdog_always_produces_terminal_error() {
    let mut c = coord();
    c.press();
    c.ready();
    c.press();
    let timer = c.deps().last_timer(CoordinatorTimerKind::Watchdog).unwrap();
    assert_eq!(timer.delay_ms, TRANSCRIPTION_WATCHDOG_MS);
    c.fire_timer(timer.id);
    assert_eq!(c.current_stage(), DictationStage::Idle);
    assert_eq!(c.deps().broadcasts.last().unwrap().state, "error");
}

/// ts: late progress and results from a cancelled operation cannot affect the next one
#[test]
fn late_progress_and_results_from_cancelled_operation_cannot_affect_next_one() {
    let mut c = coord();
    c.press();
    c.ready();
    c.press();
    let first_op = c.current_operation_id().unwrap().to_owned();
    c.cancel();
    c.press();
    c.press();
    let before = c.deps().broadcasts.len();
    c.progress(DictationProgress::Finalizing, &first_op, Some(2.0));
    c.result("stale", &first_op, None);
    assert_eq!(c.deps().broadcasts.len(), before);
    assert!(c.deps().pasted.is_empty());
}

/// ts: dictation broadcasts the explicit Gemini retry-consent stage
#[test]
fn dictation_broadcasts_explicit_gemini_retry_consent_stage() {
    let mut c = coord();
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.progress(DictationProgress::FallbackConsent, &op, None);
    assert_eq!(c.deps().broadcasts.last().unwrap().state, "fallback-consent");
}

/// ts: desktop release during cold startup is latched before recorder readiness
#[test]
fn desktop_release_during_cold_startup_is_latched_before_recorder_readiness() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.deps_mut().has_desktop_release = true;
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.release(Some(&op));
    c.ready();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: desktop release from a prior operation cannot stop a new recording
#[test]
fn desktop_release_from_prior_operation_cannot_stop_new_recording() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.deps_mut().has_desktop_release = true;
    c.press();
    let first_op = c.current_operation_id().unwrap().to_owned();
    c.ready();
    c.cancel();
    c.press();
    c.release(Some(&first_op));
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: desktop session failure during startup stops at first recorder readiness
#[test]
fn desktop_session_failure_during_startup_stops_at_first_recorder_readiness() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hold;
    c.deps_mut().has_desktop_release = true;
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    // Portal loss invokes release(op).
    c.release(Some(&op));
    c.ready();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: hybrid tap latches recording on until the next press
#[test]
fn hybrid_tap_latches_recording_on_until_next_press() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hybrid;
    c.press();
    c.ready();
    c.deps_mut().now += HYBRID_TAP_THRESHOLD_MS - 50;
    c.release(None);
    assert_eq!(c.current_stage(), DictationStage::Recording);
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: hybrid hold behaves as push-to-talk and ignores repeats while held
#[test]
fn hybrid_hold_behaves_as_push_to_talk_and_ignores_repeats_while_held() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hybrid;
    c.press();
    c.ready();
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Recording);
    c.deps_mut().now += HYBRID_TAP_THRESHOLD_MS + 50;
    c.release(None);
    let timer = c.deps().last_timer(CoordinatorTimerKind::Release).unwrap();
    c.fire_timer(timer.id);
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: hybrid measures the tap from key-down even when the pill starts slowly
#[test]
fn hybrid_measures_tap_from_key_down_even_when_pill_starts_slowly() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hybrid;
    c.press();
    c.deps_mut().now += 100;
    c.release(None);
    c.deps_mut().now += 500;
    c.ready();
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: hybrid long hold released during cold startup stops at recorder readiness
#[test]
fn hybrid_long_hold_released_during_cold_startup_stops_at_recorder_readiness() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hybrid;
    c.press();
    c.deps_mut().now += HYBRID_TAP_THRESHOLD_MS + 100;
    c.release(None);
    c.ready();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: hybrid without a key watch degrades to toggle
#[test]
fn hybrid_without_key_watch_degrades_to_toggle() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hybrid;
    c.deps_mut().hold_watch_result = Ok(false);
    c.press();
    c.ready();
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
}

/// ts: toggle mode ignores key-up events entirely
#[test]
fn toggle_mode_ignores_key_up_events_entirely() {
    let mut c = coord();
    c.press();
    c.ready();
    c.release(None);
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: each recording starts a best-effort model warm-up that cannot block capture
#[test]
fn each_recording_starts_best_effort_model_warm_up_that_cannot_block_capture() {
    let mut c = coord();
    c.press();
    c.ready();
    assert_eq!(c.deps().warmups, 1);
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: the dictionary corrects the delivered transcript after cleanup
#[test]
fn dictionary_corrects_delivered_transcript_after_cleanup() {
    let mut c = coord();
    c.deps_mut().should_cleanup = true;
    c.deps_mut().cleanup_result = Some(Ok("hello aiden".into()));
    c.deps_mut().dictionary_result = Some(Ok("hello Aiden".into()));
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("um hello aiden", &op, None);
    assert_eq!(c.deps().pasted, vec!["hello Aiden"]);
}

/// ts: a failing dictionary never loses the transcript
#[test]
fn failing_dictionary_never_loses_transcript() {
    let mut c = coord();
    c.deps_mut().dictionary_result = Some(Err("regex fail".into()));
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("hello world", &op, None);
    assert_eq!(c.deps().pasted, vec!["hello world"]);
    assert!(!c.deps().logs.is_empty());
}

/// ts: hybrid unmappable shortcut latches toggle and ignores release
#[test]
fn hybrid_unmappable_shortcut_latches_toggle_and_ignores_release() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hybrid;
    c.deps_mut().hold_key_code = None;
    c.press();
    c.ready();
    c.deps_mut().now += 1_000;
    c.release(None);
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: needs-setup never starts recording and shows the setup message
#[test]
fn needs_setup_never_starts_recording_and_shows_setup_message() {
    let mut c = coord();
    c.deps_mut().voice_result = Ok(VoiceResolutionCheck::NeedsSetup("Set up voice.".into()));
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Idle);
    assert_eq!(c.deps().warmups, 0);
    assert_eq!(c.deps().broadcasts.last().unwrap().message.as_deref(), Some("Set up voice."));
}

/// ts: a freshly created pill still receives the setup message once it is ready
#[test]
fn freshly_created_pill_still_receives_setup_message_once_ready() {
    let mut c = coord();
    c.deps_mut().voice_result = Ok(VoiceResolutionCheck::NeedsSetup("Download a model.".into()));
    c.press();
    c.ready();
    let errors: Vec<_> = c.deps().broadcasts.iter().filter(|b| b.state == "error").collect();
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[1].message.as_deref(), Some("Download a model."));
}

/// ts: a failed provider check is shown as an error and never records
#[test]
fn failed_provider_check_is_shown_as_error_and_never_records() {
    let mut c = coord();
    c.deps_mut().voice_result = Err("keychain boom".into());
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Idle);
    assert_eq!(c.deps().broadcasts.last().unwrap().message.as_deref(), Some(VOICE_CHECK_FAILED_MESSAGE));
}

/// ts: a hybrid tap during a slow provider check still latches recording on
#[test]
fn hybrid_tap_during_slow_provider_check_still_latches_recording_on() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hybrid;
    c.press();
    c.deps_mut().now += 100;
    c.release(None);
    c.ready();
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: a hybrid setup failure stops watching the key
#[test]
fn hybrid_setup_failure_stops_watching_the_key() {
    let mut c = coord();
    c.deps_mut().activation_mode = DictationActivationMode::Hybrid;
    c.deps_mut().voice_result = Ok(VoiceResolutionCheck::NeedsSetup("Needs setup".into()));
    c.press();
    assert_eq!(c.deps().hold_watch_starts, 1);
    assert_eq!(c.deps().hold_watch_stops, 1);
}

/// ts: the watchdog grows with long recordings so it never preempts the worker
#[test]
fn watchdog_grows_with_long_recordings_so_it_never_preempts_worker() {
    let mut c = coord();
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.progress(DictationProgress::Finalizing, &op, Some(600.0));
    let timer = c.deps().last_timer(CoordinatorTimerKind::Watchdog).unwrap();
    assert_eq!(timer.delay_ms, transcription_watchdog_ms(Some(600.0)));
    assert!(timer.delay_ms > TRANSCRIPTION_WATCHDOG_MS);
}

/// ts: an absurd recording length cannot overflow the watchdog timer
#[test]
fn absurd_recording_length_cannot_overflow_watchdog_timer() {
    assert_eq!(transcription_watchdog_ms(Some(10_000_000.0)), MAX_TIMER_DELAY_MS);
}

/// ts: the pill is told which provider the press resolved, so it starts without asking again
#[test]
fn pill_is_told_which_provider_press_resolved() {
    let mut c = coord();
    let local = VoiceProviderResolution::ReadyLocal { model_id: "parakeet-v3".into(), automatic: true };
    c.deps_mut().voice_result = Ok(VoiceResolutionCheck::Ready(local.clone()));
    c.press();
    c.ready();
    assert_eq!(c.deps().broadcasts.last().unwrap().voice, Some(local));
}

/// ts: the paste checks start when capture stops, before the transcript arrives
#[test]
fn paste_checks_start_when_capture_stops_before_transcript_arrives() {
    let mut c = coord();
    c.press();
    c.ready();
    assert_eq!(c.deps().prepare_deliveries, 0);
    c.press();
    assert_eq!(c.deps().prepare_deliveries, 1);
}

/// ts: a failing paste check never blocks the stop
#[test]
fn failing_paste_check_never_blocks_stop() {
    let mut c = coord();
    c.deps_mut().prepare_delivery_fails = true;
    c.press();
    c.ready();
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
    assert!(!c.deps().logs.is_empty());
}

/// ts: each delivered dictation reports how long every stage took
#[test]
fn each_delivered_dictation_reports_how_long_every_stage_took() {
    let mut c = coord();
    c.deps_mut().on_paste_advance_ms = 25;
    c.press();
    c.deps_mut().now += 40;
    c.ready();
    c.deps_mut().now += 200;
    c.press();
    c.deps_mut().now += 150;
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("timed", &op, None);
    assert_eq!(
        c.deps().timings,
        vec![DictationTiming {
            operation_id: op,
            start_ms: 40,
            speech_ms: 200,
            transcribe_ms: 150,
            deliver_ms: 25,
            outcome: PasteOutcome::Pasted,
        }]
    );
}

/// ts: a pill loaded ahead of time records on the first press
#[test]
fn pill_loaded_ahead_of_time_records_on_first_press() {
    let mut c = coord();
    c.prepare();
    c.ready();
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: a pill recreated ahead of time must report ready before recording starts
#[test]
fn pill_recreated_ahead_of_time_must_report_ready_before_recording_starts() {
    let mut c = coord();
    c.prepare();
    c.ready();
    c.deps_mut().prepare_creates_pill = true;
    c.prepare();
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Starting);
    c.ready();
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: a dictation that reached the text field counts once by its engine, and a discarded one counts nothing
#[test]
fn dictation_reaching_text_field_counts_once_by_engine_and_discarded_counts_nothing() {
    let mut c = coord();
    c.deps_mut().voice_result = Ok(VoiceResolutionCheck::Ready(VoiceProviderResolution::ReadyLocal {
        model_id: "parakeet-v3".into(),
        automatic: true,
    }));
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("hello", &op, None);
    assert_eq!(c.deps().analytics, vec![VoiceUsedEvent { mode: "dictation", engine: "local" }]);

    c.press();
    c.press();
    let op2 = c.current_operation_id().unwrap().to_owned();
    c.result("   ", &op2, None);
    assert_eq!(c.deps().analytics.len(), 1);
}

/// ts: History on: the pill is told what to capture, and a failure is saved with its recording and offered for retry
#[test]
fn history_on_pill_told_what_to_capture_and_failure_saved_and_retryable() {
    let mut c = coord();
    c.deps_mut().history_policy = Some(DictationHistoryPolicy {
        retention: DictationHistoryRetention::SevenDays,
        audio: DictationHistoryAudioPolicy::Failed,
    });
    c.press();
    c.ready();
    assert_eq!(c.deps().broadcasts.last().unwrap().history_capture, Some(DictationHistoryAudioPolicy::Failed));
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.error("Network down", &op, Some(capture(3.0)));
    assert_eq!(c.deps().history_records.len(), 1);
    assert_eq!(c.deps().history_records[0].status, DictationHistoryStatus::Failed);
    let last = c.deps().broadcasts.last().unwrap();
    assert!(last.retryable);
    assert!(last.saved_to_history);
}

/// ts: History on: a success is saved after it is pasted, with the final and raw text and no recording
#[test]
fn history_on_success_saved_after_pasted_with_final_and_raw_text() {
    let mut c = coord();
    c.deps_mut().history_policy = Some(DictationHistoryPolicy {
        retention: DictationHistoryRetention::SevenDays,
        audio: DictationHistoryAudioPolicy::Failed,
    });
    c.deps_mut().dictionary_result = Some(Ok("Hello Aiden".into()));
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("hello aiden", &op, Some(capture(2.0)));
    assert_eq!(c.deps().history_records.len(), 1);
    let rec = &c.deps().history_records[0];
    assert_eq!(rec.text, "Hello Aiden");
    assert_eq!(rec.raw_text.as_deref(), Some("hello aiden"));
    assert_eq!(rec.outcome, Some(DictationHistoryOutcome::Pasted));
    assert!(rec.audio.is_none());
}

/// ts: a History write that never finishes does not hold back the paste or the next press
#[test]
fn history_write_that_never_finishes_does_not_hold_back_paste_or_next_press() {
    let mut c = coord();
    c.deps_mut().history_policy = Some(DictationHistoryPolicy {
        retention: DictationHistoryRetention::SevenDays,
        audio: DictationHistoryAudioPolicy::Failed,
    });
    c.deps_mut().history_write_result = Ok(aiden_voice::coordinator::HistoryWriteResult::Pending);
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("fast paste", &op, Some(capture(1.0)));
    assert_eq!(c.deps().pasted, vec!["fast paste"]);
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Recording);
}

/// ts: a failing History write is logged and the dictation still pastes
#[test]
fn failing_history_write_is_logged_and_dictation_still_pastes() {
    let mut c = coord();
    c.deps_mut().history_policy = Some(DictationHistoryPolicy {
        retention: DictationHistoryRetention::SevenDays,
        audio: DictationHistoryAudioPolicy::Failed,
    });
    c.deps_mut().history_write_result = Err("disk full".into());
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("still pasted", &op, Some(capture(1.0)));
    assert_eq!(c.deps().pasted, vec!["still pasted"]);
    assert!(!c.deps().logs.is_empty());
}

/// ts: cancelled and empty dictations are never saved, and failures before any audio are not retryable
#[test]
fn cancelled_and_empty_dictations_never_saved_and_zero_audio_failures_not_retryable() {
    let mut c = coord();
    c.deps_mut().history_policy = Some(DictationHistoryPolicy {
        retention: DictationHistoryRetention::SevenDays,
        audio: DictationHistoryAudioPolicy::All,
    });
    c.press();
    c.ready();
    c.cancel();
    assert!(c.deps().history_records.is_empty());

    c.press();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.result("  ", &op, Some(capture(1.0)));
    assert!(c.deps().history_records.is_empty());

    c.press();
    let op2 = c.current_operation_id().unwrap().to_owned();
    c.error("No mic", &op2, Some(capture(0.0)));
    assert!(c.deps().history_records.is_empty());
    assert!(!c.deps().broadcasts.last().unwrap().retryable);
}

/// ts: History off: the pill sends no audio and nothing is saved, but a failure can still be retried from the pill
#[test]
fn history_off_pill_sends_no_audio_and_nothing_saved_but_failure_retryable() {
    let mut c = coord();
    c.deps_mut().history_policy = Some(DictationHistoryPolicy {
        retention: DictationHistoryRetention::Off,
        audio: DictationHistoryAudioPolicy::All,
    });
    c.press();
    c.ready();
    assert_eq!(c.deps().broadcasts.last().unwrap().history_capture, None);
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.error("Network down", &op, Some(capture(2.0)));
    assert!(c.deps().history_records.is_empty());
    let last = c.deps().broadcasts.last().unwrap();
    assert!(last.retryable);
    assert!(!last.saved_to_history);
}

/// ts: the pill's Retry starts a new operation that pastes and updates the same History entry
#[test]
fn pill_retry_starts_new_operation_that_pastes_and_updates_same_history_entry() {
    let mut c = coord();
    c.deps_mut().history_policy = Some(DictationHistoryPolicy {
        retention: DictationHistoryRetention::SevenDays,
        audio: DictationHistoryAudioPolicy::Failed,
    });
    c.press();
    c.ready();
    c.press();
    let op1 = c.current_operation_id().unwrap().to_owned();
    c.error("Timeout", &op1, Some(capture(4.0)));
    let entry_id = c.deps().history_records[0].id.clone();

    let op2 = c.retry(&op1).unwrap();
    assert_eq!(c.current_stage(), DictationStage::Transcribing);
    c.result("recovered words", &op2, Some(capture(4.0)));
    assert_eq!(c.deps().pasted, vec!["recovered words"]);
    assert_eq!(c.deps().history_records.len(), 2);
    assert_eq!(c.deps().history_records[1].id, entry_id);
    assert_eq!(c.deps().history_records[1].status, DictationHistoryStatus::Completed);
    assert_eq!(c.deps().history_records[1].provider, DictationHistoryProvider::Openai);
}

/// ts: a failure says Saved to History only when the write lands, and stays retryable either way
#[test]
fn failure_says_saved_to_history_only_when_write_lands_and_stays_retryable_either_way() {
    let mut c = coord();
    c.deps_mut().history_policy = Some(DictationHistoryPolicy {
        retention: DictationHistoryRetention::SevenDays,
        audio: DictationHistoryAudioPolicy::Failed,
    });
    c.deps_mut().history_write_result = Ok(aiden_voice::coordinator::HistoryWriteResult::Committed(false));
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.error("Boom", &op, Some(capture(2.0)));
    let last = c.deps().broadcasts.last().unwrap();
    assert!(last.retryable);
    assert!(!last.saved_to_history);
}

/// ts: a failure whose History write hangs gives up waiting and says nothing was saved
#[test]
fn failure_whose_history_write_hangs_gives_up_waiting_and_says_nothing_was_saved() {
    let mut c = coord();
    c.deps_mut().history_policy = Some(DictationHistoryPolicy {
        retention: DictationHistoryRetention::SevenDays,
        audio: DictationHistoryAudioPolicy::Failed,
    });
    c.deps_mut().history_write_result = Ok(aiden_voice::coordinator::HistoryWriteResult::Pending);
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.error("Boom", &op, Some(capture(2.0)));
    let ack_timer = c.deps().last_timer(CoordinatorTimerKind::HistoryAck).unwrap();
    assert_eq!(ack_timer.delay_ms, HISTORY_ACK_TIMEOUT_MS);
    c.fire_timer(ack_timer.id);
    let last = c.deps().broadcasts.last().unwrap();
    assert!(last.retryable);
    assert!(!last.saved_to_history);
    assert_eq!(c.deps().last_timer(CoordinatorTimerKind::Hide).unwrap().delay_ms, RETRYABLE_ERROR_HIDE_MS);
}

/// ts: the watchdog outlasts a long cloud transcription, on first try and on Retry
#[test]
fn watchdog_outlasts_long_cloud_transcription_on_first_try_and_on_retry() {
    let mut c = coord();
    c.press();
    c.ready();
    c.press();
    let op1 = c.current_operation_id().unwrap().to_owned();
    c.progress(DictationProgress::Finalizing, &op1, Some(600.0));
    let w1 = c.deps().last_timer(CoordinatorTimerKind::Watchdog).unwrap().delay_ms;
    assert!(w1 > 315_000);
    c.error("Temporary failure", &op1, Some(capture(600.0)));
    let _op2 = c.retry(&op1).unwrap();
    let w2 = c.deps().last_timer(CoordinatorTimerKind::Watchdog).unwrap().delay_ms;
    assert_eq!(w2, w1);
}

/// ts: dismissing a retryable failure hides the pill and forgets it
#[test]
fn dismissing_retryable_failure_hides_pill_and_forgets_it() {
    let mut c = coord();
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.error("Network error", &op, Some(capture(2.0)));
    let before_hide = c.deps().hidden;
    c.cancel();
    assert_eq!(c.deps().hidden, before_hide + 1);
    assert_eq!(c.retry(&op), None);
}

fn delivering(c: &mut DictationCoordinator<FakeCoordinatorDeps>) -> String {
    c.press();
    c.ready();
    c.press();
    let op = c.current_operation_id().unwrap().to_owned();
    c.deps_mut().paste_held = true;
    c.result("hello", &op, None);
    assert_eq!(c.current_stage(), DictationStage::Delivering);
    op
}

/// `enqueue`: what comes in during `await this.deps.paste(transcript)` runs once the paste landed
/// (dictation-coordinator.ts:310-318, 684-783).
#[test]
fn a_paste_that_takes_its_time_ends_the_operation_when_it_lands() {
    let mut c = coord();
    let op = delivering(&mut c);
    c.deps_mut().now += 700;
    c.error("late", &op, None);
    c.cancel();
    c.pasted("another", Ok(PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None }));
    assert_eq!(c.current_stage(), DictationStage::Delivering, "only its own answer ends it");

    c.pasted(&op, Ok(PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None }));
    assert_eq!(c.current_stage(), DictationStage::Idle);
    assert_eq!(c.deps().states(), vec!["recording", "stopping", "delivering", "pasted"], "too late to cancel");
    assert_eq!(c.deps().timings[0].deliver_ms, 700);
    c.pasted(&op, Err("again".to_owned()));
    assert_eq!(c.deps().states().len(), 4);
}

#[test]
fn a_press_during_a_paste_starts_the_next_dictation_once_it_landed() {
    let mut c = coord();
    let op = delivering(&mut c);
    c.press();
    assert_eq!(c.current_stage(), DictationStage::Delivering);
    c.pasted(&op, Err("The app went away.".to_owned()));
    assert_eq!(c.current_stage(), DictationStage::Recording);
    let states = c.deps().states();
    assert_eq!(states[states.len() - 2..], ["error", "recording"]);
}

#[test]
fn quitting_during_a_paste_ignores_its_answer() {
    let mut c = coord();
    let op = delivering(&mut c);
    c.dispose();
    let told = c.deps().states().len();
    c.pasted(&op, Ok(PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None }));
    assert_eq!((c.current_stage(), c.deps().states().len()), (DictationStage::Idle, told));
}
