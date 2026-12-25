//! What a turn does when a model request fails: Pi's `_handlePostAgentRun`. A passing failure (a rate
//! limit, an overloaded or unreachable provider) is waited out and sent again; a request that was too
//! large is sent once more after the chat was compacted; anything else ends the turn.

use std::time::Duration;

use aiden_agent_runtime::retry::{RetryPolicy, retry_delay_ms};
use aiden_compaction::classify::{is_context_overflow, is_retryable_assistant_error};
use aiden_compaction::engine::{CompactionSettings, DEFAULT_COMPACTION_SETTINGS, SummaryRetryPolicy};
use aiden_json::Value;
use aiden_pi_ai::types::{AssistantMessage, Model, StopReason};

use super::compaction::{CompactionReason, TurnCompaction};
use super::{DaemonChats, GenerationWatchdog, TurnEvent};

/// Pi's `retry` defaults: waits of 2, 4 and 8 seconds.
const DEFAULT_RETRY: RetryPolicy =
    RetryPolicy { enabled: true, max_retries: 3, base_delay_ms: 2_000.0, max_agent_delay_ms: 60_000.0 };

/// The `compaction` and `retry` settings a profile's `settings.json` may change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct RecoverySettings {
    pub(super) compaction: CompactionSettings,
    pub(super) retry: RetryPolicy,
}

impl RecoverySettings {
    /// The settings in `value` for `model`, each with Pi's default when it is missing.
    pub(super) fn read(value: Option<&Value>, model: &Model) -> Self {
        let field = |section: &str, key: &str| value.and_then(|v| v.get(section)).and_then(|s| s.get(key));
        let number = |section: &str, key: &str, default: f64| {
            field(section, key).and_then(Value::as_f64).filter(|n| *n >= 0.0).unwrap_or(default)
        };
        let enabled = |section: &str| field(section, "enabled").and_then(Value::as_bool).unwrap_or(true);
        // `getCompactionTokenSetting`: what the profile says about this very model comes first.
        let own = field("compaction", "modelOverrides").and_then(|all| all.get(&model_settings_key(model)));
        let tokens = |key: &str, default: f64| {
            let own = own.and_then(|own| own.get(key)).and_then(Value::as_f64).filter(|n| *n >= 0.0);
            own.unwrap_or_else(|| number("compaction", key, default))
        };
        let compaction = DEFAULT_COMPACTION_SETTINGS;
        Self {
            compaction: CompactionSettings {
                enabled: enabled("compaction"),
                reserve_tokens: tokens("reserveTokens", compaction.reserve_tokens),
                keep_recent_tokens: tokens("keepRecentTokens", compaction.keep_recent_tokens),
            },
            retry: RetryPolicy {
                enabled: enabled("retry"),
                max_retries: number("retry", "maxRetries", f64::from(DEFAULT_RETRY.max_retries)) as u32,
                base_delay_ms: number("retry", "baseDelayMs", DEFAULT_RETRY.base_delay_ms),
                max_agent_delay_ms: number("retry", "maxAgentDelayMs", DEFAULT_RETRY.max_agent_delay_ms),
            },
        }
    }

    /// The same patience for a summary request.
    pub(super) fn summary_retry(&self) -> SummaryRetryPolicy {
        let RetryPolicy { enabled, max_retries, base_delay_ms, .. } = self.retry;
        SummaryRetryPolicy { enabled, max_retries, base_delay_ms }
    }
}

/// How `settings.json` names a model.
pub(crate) fn model_settings_key(model: &Model) -> String {
    format!("{}/{}", model.provider, model.id)
}

/// What to do with a reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NextStep {
    /// It is the answer, or it failed for good.
    Keep,
    /// Forget it and send the same request again.
    Resend,
    /// Forget it and send the request rebuilt from the compacted journal.
    ResendCompacted,
}

/// The recovery state of one turn.
pub(super) struct Recovery {
    policy: RetryPolicy,
    attempt: u32,
    compacted: bool,
}

impl Recovery {
    pub(super) fn new(policy: RetryPolicy) -> Self {
        Self { policy, attempt: 0, compacted: false }
    }

    /// Decides about the newest reply, after whatever waiting or compacting that takes. `Err` when the
    /// turn was stopped meanwhile. `calls_tools` marks a reply whose tool calls keep the turn going.
    pub(super) async fn after_reply<F: Fn(&str, Value)>(
        &mut self,
        daemon: &DaemonChats,
        turn: &TurnCompaction<'_, F>,
        watchdog: &GenerationWatchdog,
        reply: &AssistantMessage,
        calls_tools: bool,
        may_compact: bool,
    ) -> Result<NextStep, String> {
        let failed = reply.stop_reason == StopReason::Error;
        let too_large = is_context_overflow(reply, Some(turn.model.context_window));
        let error = reply.error_message.clone().filter(|error| !error.is_empty());
        if !failed {
            self.report_retried(turn, None);
        } else if !too_large && is_retryable_assistant_error(reply) && self.wait(turn, watchdog, error.clone()).await? {
            return Ok(NextStep::Resend);
        } else {
            self.report_retried(turn, Some(error.unwrap_or_else(|| "Unknown error".to_owned())));
        }
        // A whole answer stands, however full the context is; the check after it makes the room.
        let out_of_room = (failed && too_large) || (!calls_tools && (too_large || cut_short(reply, turn.model)));
        if !out_of_room || reply.stop_reason == StopReason::Stop {
            if !failed && reply.stop_reason != StopReason::Length {
                self.compacted = false;
            }
            return Ok(NextStep::Keep);
        }
        if !may_compact {
            return Ok(NextStep::Keep);
        }
        if std::mem::replace(&mut self.compacted, true) {
            let error = if too_large {
                "Context overflow recovery failed after one compact-and-retry attempt. Try reducing context or switching to a larger-context model."
            } else {
                "Truncated response recovery failed after one compact-and-retry attempt."
            };
            turn.report(TurnEvent::CompactionEnd {
                reason: CompactionReason::Overflow,
                will_retry: false,
                written: None,
                aborted: false,
                error: Some(error.to_owned()),
            });
            return Ok(NextStep::Keep);
        }
        watchdog.activity();
        let compacted = daemon.compact_overflow(turn).await?;
        watchdog.activity();
        Ok(if compacted { NextStep::ResendCompacted } else { NextStep::Keep })
    }

    /// Waits before the next attempt. `false` when there is none left.
    async fn wait<F>(
        &mut self,
        turn: &TurnCompaction<'_, F>,
        watchdog: &GenerationWatchdog,
        error: Option<String>,
    ) -> Result<bool, String> {
        if !self.policy.enabled || self.attempt >= self.policy.max_retries {
            return Ok(false);
        }
        self.attempt += 1;
        let delay_ms = retry_delay_ms(&self.policy, self.attempt);
        turn.report(TurnEvent::RetryStart {
            attempt: self.attempt,
            max_attempts: self.policy.max_retries,
            delay_ms,
            error: error.unwrap_or_else(|| "Unknown error".to_owned()),
        });
        // The wait has an end of its own, so its silence is not a stalled provider.
        let hold = watchdog.hold();
        let stopped = tokio::select! {
            () = turn.run.cancel.cancelled() => true,
            () = tokio::time::sleep(Duration::from_millis(delay_ms as u64)) => false,
        };
        drop(hold);
        if stopped {
            self.report_retried(turn, Some("Retry cancelled".to_owned()));
            return Err("Generation cancelled.".to_owned());
        }
        Ok(true)
    }

    fn report_retried<F>(&mut self, turn: &TurnCompaction<'_, F>, error: Option<String>) {
        let attempt = std::mem::take(&mut self.attempt);
        if attempt > 0 {
            turn.report(TurnEvent::RetryEnd { attempt, error });
        }
    }
}

/// `isRecoverableLength`: the reply was cut off before the model's own output limit, so the context
/// left it too little room.
fn cut_short(reply: &AssistantMessage, model: &Model) -> bool {
    reply.stop_reason == StopReason::Length && model.max_tokens > 0.0 && reply.usage.output < model.max_tokens
}

#[cfg(test)]
mod tests {
    use aiden_json::json;
    use aiden_pi_ai::catalog::pinned_models;

    use super::*;

    #[test]
    fn a_profile_may_change_when_it_compacts_and_retries() {
        let model = &pinned_models("openai")[0];
        assert_eq!(
            RecoverySettings::read(None, model),
            RecoverySettings { compaction: DEFAULT_COMPACTION_SETTINGS, retry: DEFAULT_RETRY }
        );
        let settings = json!({
            "compaction": { "enabled": false, "keepRecentTokens": 1 },
            "retry": { "maxRetries": 1, "baseDelayMs": 5, "maxAgentDelayMs": -1 },
        });
        let changed = RecoverySettings::read(Some(&settings), model);
        assert!(!changed.compaction.enabled);
        assert_eq!(changed.compaction.keep_recent_tokens, 1.0);
        assert_eq!(changed.compaction.reserve_tokens, DEFAULT_COMPACTION_SETTINGS.reserve_tokens);
        assert_eq!((changed.retry.max_retries, changed.retry.base_delay_ms), (1, 5.0));
        assert_eq!(changed.retry.max_agent_delay_ms, 60_000.0);
        assert!(changed.retry.enabled);
    }

    #[test]
    fn a_models_own_compaction_settings_come_before_the_profiles() {
        let models = pinned_models("openai");
        let [model, other, ..] = &models[..] else { panic!("two models") };
        let settings = json!({ "compaction": {
            "reserveTokens": 7, "keepRecentTokens": 8,
            "modelOverrides": { model_settings_key(model): { "keepRecentTokens": 9 } },
        } });
        let budget = |model| {
            let settings = RecoverySettings::read(Some(&settings), model).compaction;
            (settings.reserve_tokens, settings.keep_recent_tokens)
        };
        assert_eq!(budget(model), (7.0, 9.0));
        assert_eq!(budget(other), (7.0, 8.0));
    }
}
