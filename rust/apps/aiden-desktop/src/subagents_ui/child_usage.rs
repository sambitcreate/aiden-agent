//! What a helper's model calls add to Settings → Usage (`recordUsage`,
//! `main/services/subagents/subagent-child-runtime.ts:42`). Their cost counts toward the chat where
//! the request is made ([`PiRuntime::stream_child_for_chat`]).

use std::sync::Arc;

use aiden_chat_orchestration::usage::ResponseUsage;
use aiden_pi_ai::{AssistantMessage, Model};

use crate::turns::generation::PiRuntime;

/// Records one finished answer.
pub(crate) type AnswerRecorder = Arc<dyn Fn(&AssistantMessage) + Send + Sync>;

/// Records `model`'s answers in Usage as `source`.
pub(crate) fn answer_recorder(pi: &PiRuntime, model: &Model, source: &'static str) -> Option<AnswerRecorder> {
    let bridge = pi.usage_limit_bridge()?;
    let recorder = bridge.limits.usage_recorder(pi.provider_book());
    let (local, model, clock) = (runs_locally(pi, &model.provider), model.clone(), Arc::clone(&bridge.clock));
    Some(Arc::new(move |message| {
        recorder.record(&ResponseUsage::from_assistant(message, &model, local, source, clock.now_ms() as f64));
    }))
}

/// Whether the provider runs on this computer, so its answers cost nothing.
pub(crate) fn runs_locally(pi: &PiRuntime, provider_id: &str) -> bool {
    pi.provider_book().get(provider_id).is_some_and(|provider| {
        aiden_provider_prefs::helpers::is_local_provider_deployment(
            provider.deployment.as_deref(),
            Some(provider.base_url.as_str()),
        )
    })
}
