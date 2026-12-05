//! `renderer/shared/model-call-retry.ts`: a failed model request about to be sent again.

use aiden_json::Value;
use aiden_shared::js::is_safe_integer;

/// The most tries one run of failures may take.
pub const MAX_ATTEMPTS: f64 = 16.0;

/// `ModelCallRetryView`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelCallRetryView {
    /// The try about to start, from 2.
    pub attempt: f64,
    /// The most tries this run may take.
    pub max_attempts: f64,
    /// Epoch ms when the next try is sent.
    pub retry_at: f64,
}

/// `parseModelCallRetryView`: fail closed on anything malformed.
pub fn parse_model_call_retry_view(value: Option<&Value>) -> Option<ModelCallRetryView> {
    let object = value?.as_object()?;
    let attempt = object.get("attempt").and_then(Value::as_f64)?;
    let max_attempts = object.get("maxAttempts").and_then(Value::as_f64)?;
    let retry_at = object.get("retryAt").and_then(Value::as_f64)?;
    if !is_safe_integer(attempt)
        || !is_safe_integer(max_attempts)
        || !retry_at.is_finite()
        || attempt < 2.0
        || max_attempts > MAX_ATTEMPTS
        || attempt > max_attempts
    {
        return None;
    }
    Some(ModelCallRetryView { attempt, max_attempts, retry_at })
}

/// `modelCallRetryLabel`: "Trying again in 8s (2 of 6)", then "Trying again (2 of 6)…".
pub fn model_call_retry_label(view: &ModelCallRetryView, now: f64) -> String {
    let seconds = ((view.retry_at - now) / 1_000.0).ceil();
    let count = format!(
        "({} of {})",
        aiden_json::js_number_to_string(view.attempt),
        aiden_json::js_number_to_string(view.max_attempts)
    );
    if seconds > 0.0 {
        format!("Trying again in {}s {count}", aiden_json::js_number_to_string(seconds))
    } else {
        format!("Trying again {count}…")
    }
}
