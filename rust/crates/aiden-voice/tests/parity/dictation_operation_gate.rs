//! port-of: renderer/lib/dictation-operation-gate.test.ts

use aiden_voice::operation_gate::{
    DICTATION_TIMEOUT_MESSAGE, DictationDeadline, DictationOperationGate, recover_committed_live_transcript,
    transcription_budget_ms, voice_error_message,
};

/// ts: duplicate starts are rejected while microphone permission is pending
#[test]
fn duplicate_starts_rejected_while_microphone_permission_pending() {
    let mut gate = DictationOperationGate::new();
    let first = gate.begin_start().unwrap();
    assert_eq!(gate.begin_start(), None);
    gate.finish_start(first);
    assert!(gate.begin_start().is_some());
}

/// ts: cancel invalidates a pending microphone start and any late completion
#[test]
fn cancel_invalidates_pending_microphone_start_and_late_completion() {
    let mut gate = DictationOperationGate::new();
    let token = gate.begin_start().unwrap();
    gate.cancel();
    assert!(!gate.is_current(token));
    assert!(gate.begin_start().is_some());
}

/// ts: transcription timeout recovers instead of waiting forever
#[test]
fn transcription_timeout_recovers_instead_of_waiting_forever() {
    assert!(DICTATION_TIMEOUT_MESSAGE.contains("Transcription timed out"));
}

/// ts: one deadline budget is shared across sequential operations
#[test]
fn one_deadline_budget_shared_across_sequential_operations() {
    let deadline = DictationDeadline::new(50, 100);
    assert!(deadline.check_or_timeout(100, None::<fn()>).is_ok());
    assert_eq!(deadline.remaining(149), 1);
    let err = deadline.check_or_timeout(151, None::<fn()>).unwrap_err();
    assert!(err.contains("took too long"), "got: {err}");
}

/// ts: on-device transcription covers a supervised load, a retry and the transcribe deadline
#[test]
fn on_device_transcription_covers_supervised_load_retry_and_transcribe_deadline() {
    assert_eq!(transcription_budget_ms("gemini", None), 45_000);
    assert_eq!(transcription_budget_ms("openai", None), 45_000);
    assert_eq!(transcription_budget_ms("local", None), 615_000);
    assert_eq!(transcription_budget_ms("local", Some(3.0)), 615_000);
}

/// ts: a budget beyond the timer range still waits instead of expiring at once
#[test]
fn budget_beyond_timer_range_still_waits_instead_of_expiring_at_once() {
    let deadline = DictationDeadline::new(transcription_budget_ms("local", Some(10_000_000.0)), 1_000);
    assert!(deadline.remaining(1_020) > 0);
    assert!(deadline.check_or_timeout(1_020, None::<fn()>).is_ok());
}

/// ts: on-device budgets scale with the recording length; cloud budgets grow once a recording is chunked
#[test]
fn on_device_budgets_scale_with_recording_length_cloud_budgets_grow_when_chunked() {
    assert_eq!(transcription_budget_ms("local", Some(600.0)), 24_375_000);
    assert_eq!(transcription_budget_ms("openai", Some(60.0)), 45_000);
    assert_eq!(transcription_budget_ms("openai", Some(600.0)), 315_000);
    assert_eq!(transcription_budget_ms("gemini", Some(600.0)), 315_000);
    assert_eq!(transcription_budget_ms("gemini", Some(1_800.0)), 600_000);
}

/// ts: a stuck cancellation request cannot extend the transcription deadline
#[test]
fn stuck_cancellation_request_cannot_extend_transcription_deadline() {
    let deadline = DictationDeadline::new(1, 0);
    let mut cancelled = false;
    let err = deadline.check_or_timeout(2, Some(|| cancelled = true)).unwrap_err();
    assert!(cancelled);
    assert!(err.contains("took too long"));
}

/// ts: an already-expired deadline does not await a stuck cancellation request
#[test]
fn already_expired_deadline_does_not_await_stuck_cancellation_request() {
    let deadline = DictationDeadline::new(1, 10);
    let mut cancelled = false;
    let err = deadline.check_or_timeout(12, Some(|| cancelled = true)).unwrap_err();
    assert!(cancelled);
    assert!(err.contains("took too long"));
}

/// ts: voice errors hide Electron wrappers and provide actionable setup copy
#[test]
fn voice_errors_hide_electron_wrappers_and_provide_actionable_setup_copy() {
    assert_eq!(
        voice_error_message(
            "Error invoking remote method 'voice:streamStart': Error: Set up Google Gemini in Settings → Models & Providers → Providers to use voice input."
        ),
        "Gemini needs an API key. Add it in Settings → Models & Providers → Providers, then try again."
    );
    assert_eq!(
        voice_error_message(
            "Error invoking remote method 'voice:transcribe': Error: Set up OpenAI in Settings → Models & Providers → Providers to use voice input."
        ),
        "OpenAI needs an API key for voice input. Add it in Settings → Models & Providers → Providers, then try again."
    );
    assert_eq!(
        voice_error_message("Gemini Live transcription timed out while finalizing."),
        "Transcription took too long. Try again with a shorter recording."
    );
}

/// ts: an on-device worker that crashed twice asks for a retry, not a model download
#[test]
fn on_device_worker_that_crashed_twice_asks_for_retry_not_model_download() {
    let message = voice_error_message(
        "Error invoking remote method 'voice:transcribeLocal': Error: On-device transcription couldn't finish (decode-failed). Try again.",
    );
    assert!(!message.contains("Download"), "got: {message}");
    assert!(message.contains("couldn’t finish") || message.contains("couldn't finish"), "got: {message}");
    let download_msg = voice_error_message(
        "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech → Voice.",
    );
    assert!(download_msg.contains("Download"), "got: {download_msg}");
}

/// ts: committed live text survives an empty or failed final handshake
#[test]
fn committed_live_text_survives_empty_or_failed_final_handshake() {
    assert_eq!(recover_committed_live_transcript(Some(""), Some(" already visible ")), "already visible");
    assert_eq!(recover_committed_live_transcript(Some(" final "), Some("older")), "final");
}

/// ts: an on-device engine that can't start advises a restart, not a model download
#[test]
fn on_device_engine_that_cant_start_advises_restart_not_model_download() {
    let message = voice_error_message(
        "Error invoking remote method 'voice:transcribeLocal': Error: On-device voice couldn't start. Restart Aiden, or choose a cloud provider in Settings → Voice & Speech → Voice.",
    );
    assert!(message.contains("couldn't start") || message.contains("couldn’t start"), "got: {message}");
    assert!(message.contains("Restart Aiden"), "got: {message}");
    assert!(!message.contains("Download"), "got: {message}");
}
