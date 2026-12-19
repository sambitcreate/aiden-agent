//! port-of: renderer/lib/gemini-recorded-retry.test.ts

use aiden_voice::gemini_recorded_retry::{
    GEMINI_RECORDED_RETRY_DESCRIPTION, GeminiRecordedRetryConsent, needs_gemini_recorded_retry,
};

/// ts: recorded Gemini retries are offered only after an empty Live attempt
#[test]
fn recorded_gemini_retries_are_offered_only_after_an_empty_live_attempt() {
    assert!(needs_gemini_recorded_retry(true, "", true));
    assert!(!needs_gemini_recorded_retry(true, " committed text ", true));
    assert!(!needs_gemini_recorded_retry(true, "", false));
    assert!(!needs_gemini_recorded_retry(false, "", true));
}

/// ts: a recorded retry cannot proceed before explicit approval
#[test]
fn a_recorded_retry_cannot_proceed_before_explicit_approval() {
    let mut consent = GeminiRecordedRetryConsent::default();
    assert_eq!(consent.request("recording"), None);
    assert_eq!(consent.pending(), Some(&"recording"), "nothing is released before the answer");
    assert_eq!(consent.resolve(true), Some(("recording", true)));
    assert_eq!(consent.resolve(true), None, "one answer releases one recording");
}

/// ts: dismissal and superseding prompts deny the pending paid retry
#[test]
fn dismissal_and_superseding_prompts_deny_the_pending_paid_retry() {
    let mut consent = GeminiRecordedRetryConsent::default();
    assert_eq!(consent.request("abandoned"), None);
    assert_eq!(consent.request("current"), Some("abandoned"), "the earlier prompt is denied");
    assert_eq!(consent.resolve(false), Some(("current", false)));
    assert!(GEMINI_RECORDED_RETRY_DESCRIPTION.contains("another Gemini API request and may incur cost"));
}
