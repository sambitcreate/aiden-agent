//! When a Bot's model request that failed goes again: main's `BOT_HARNESS_SETTINGS.retry`
//! (harness-host.ts:55-58) with pi-durable's rule (`generation.js:670-677`). Only the request is sent
//! again. The tools a turn already ran keep their results.

use std::time::Duration;

use aiden_agent_runtime::retry::{RetryPolicy, retry_delay_ms};
use aiden_compaction::{is_context_overflow, is_retryable_assistant_error, is_usage_limit_error};
use aiden_pi_ai::AssistantMessage;

/// Whether `failed` may be gone at the next try: a dropped connection, a server error, a rate limit. A
/// request that was too long is not, nor is a usage limit that was waited for already.
pub(crate) fn may_pass(failed: &AssistantMessage) -> bool {
    is_retryable_assistant_error(failed) && !is_context_overflow(failed, None) && !is_usage_limit_error(failed)
}

/// How long to wait before the next try, after `retries` of them. `None`: `failed` is the answer.
pub(crate) fn wait_before_retry(policy: &RetryPolicy, failed: &AssistantMessage, retries: u32) -> Option<Duration> {
    let again = policy.enabled && retries < policy.max_retries && may_pass(failed);
    again.then(|| Duration::from_millis(retry_delay_ms(policy, retries + 1) as u64))
}
