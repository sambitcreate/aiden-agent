//! `model-call-retry.ts`: the managed run's provider retry policy.

use crate::harness::RetryEvent;
use crate::ports::CompactionCheck;

/// `MODEL_CALL_RETRY_POLICY`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryPolicy {
    /// Retries enabled.
    pub enabled: bool,
    /// Retries after the first attempt.
    pub max_retries: u32,
    /// First wait.
    pub base_delay_ms: f64,
    /// Longest wait.
    pub max_agent_delay_ms: f64,
}

/// `MODEL_CALL_RETRY_POLICY`: waits of 2, 4, 8, 16 and 32 seconds.
pub const MODEL_CALL_RETRY_POLICY: RetryPolicy =
    RetryPolicy { enabled: true, max_retries: 5, base_delay_ms: 2_000.0, max_agent_delay_ms: 60_000.0 };

/// `MODEL_CALL_TIMEOUT_MAX_RETRIES`.
pub const MODEL_CALL_TIMEOUT_MAX_RETRIES: u32 = 2;

/// `PI_RUNTIME_MAX_ATTEMPTS`.
pub const PI_RUNTIME_MAX_ATTEMPTS: u32 = 7;

impl RetryEvent {
    /// The retry a compaction check asked for after `failed` failures in a row. Answers in
    /// between, such as a continued reply, never use up the retry budget.
    pub(crate) fn for_check(check: &CompactionCheck, failed: u32, keeps_partial: bool) -> Self {
        let attempt = (failed + 1).max(check.retry_attempt.unwrap_or_default());
        Self {
            attempt,
            max_attempts: attempt.max(check.max_attempts.unwrap_or(2)),
            overflow: check.compacted || check.media_recovery,
            delay_ms: check.retry_delay_ms.unwrap_or(0.0),
            keeps_partial,
        }
    }
}

/// `isModelCallTimeout`: `/\btimed? ?out\b|\btimeout\b|\bETIMEDOUT\b/iu`.
pub fn is_model_call_timeout(error_message: Option<&str>) -> bool {
    let Some(text) = error_message else { return false };
    let chars: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let word = |c: Option<&char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_');
    let at = |i: usize, s: &str| s.chars().enumerate().all(|(k, c)| chars.get(i + k) == Some(&c));
    (0..chars.len()).any(|i| {
        if i > 0 && word(chars.get(i - 1)) {
            return false;
        }
        let ends = |len: usize| !word(chars.get(i + len));
        if at(i, "etimedout") && ends(9) {
            return true;
        }
        if !at(i, "time") {
            return false;
        }
        let mut j = i + 4;
        if chars.get(j) == Some(&'d') {
            j += 1;
        }
        if chars.get(j) == Some(&' ') {
            j += 1;
        }
        at(j, "out") && !word(chars.get(j + 3))
    })
}

/// `retryDelayMs(policy, retry)`: `base * 2^(retry-1)`, capped, never negative.
pub fn retry_delay_ms(policy: &RetryPolicy, retry: u32) -> f64 {
    let exponent = retry.saturating_sub(1).min(30);
    let delay = policy.base_delay_ms * f64::from(1u32 << exponent);
    delay.min(policy.max_agent_delay_ms).max(0.0)
}
