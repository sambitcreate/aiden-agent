//! The request behind one compaction of a serve chat (`compactWithoutMemoryFacts` of
//! `packages/cli/src/daemon-compaction-memory.ts`): the turn's cached request continued when that is
//! allowed and fits, otherwise Pi's isolated summary. An empty, cut-off or refused answer is never a
//! summary.

use std::collections::HashSet;

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal};
use aiden_agent_runtime::side_call_prefix::{SideCallPrefix, prefix_continues_context};
use aiden_agent_runtime::{CompletionRequest, ContinuationRequest, SessionEntry};
use aiden_compaction::cached_prefix::{CachedPrefixSummaryRequest, summary_on_cached_prefix};
use aiden_compaction::compact_messages_for_llm_summary;
use aiden_compaction::engine::{
    Preparation, SummaryRequestContext, SummaryRetryCallbacks, SummaryRetryPolicy, compact,
};
use aiden_compaction::facts::{memory_fact_lines_in_branch, without_memory_facts, without_stated_memory_facts};
use aiden_compaction::summary_runtime::{SummaryRequestMeta, SummaryRuntimePort};
use aiden_compaction::vcc::local_compiler;
use aiden_core::{Clock as _, RandomIds, SystemClock};
use aiden_generation_core::prompt_cache::{CacheModel, with_prompt_cache_breakpoints_payload};
use aiden_json::Value;
use aiden_pi_ai::AbortHandle;
use aiden_pi_ai::transport::PayloadFn;
use aiden_pi_ai::types::{
    AssistantMessage, Content, Context, Message, MessageContent, Model, SimpleStreamOptions, StopReason, SystemMessage,
    Usage,
};
use aiden_shared::redaction::redact_model_text;
use async_trait::async_trait;

use super::{CliAuthorityCheck, CliModelRuntime, assistant_text};

/// The chat's last completed request, which a summary may continue.
#[derive(Clone)]
pub struct CachedSessionPrefix {
    /// The request with its reply.
    pub request: SideCallPrefix,
    /// The part of the system prompt that stays the same, when it has a changing tail.
    pub stable_head: Option<String>,
}

/// Inputs for [`compact_without_memory_facts`].
pub struct CompactionInput<'a> {
    /// Model runtime used to dispatch the summarization request.
    pub runtime: &'a CliModelRuntime,
    /// Model used for summarization.
    pub model: &'a Model,
    /// Optional explicit API key override (`None` resolves via `runtime`'s `ProviderAuthPort`).
    pub api_key: Option<&'a str>,
    /// Thinking level of the turn, `None` for off.
    pub thinking_level: Option<&'a str>,
    /// What is summarized and what is kept.
    pub preparation: &'a Preparation,
    /// Memory facts previously injected into this chat's prompt.
    pub told_facts: &'a HashSet<String>,
    /// Currently approved memory facts for the workspace.
    pub approved_facts: &'a [String],
    /// The last request, when the history still ends with its reply.
    pub cached_prefix: Option<(&'a CachedSessionPrefix, &'a AssistantMessage)>,
    /// The kept tail was cut down, so the summary must cover the latest messages too.
    pub tail_shortened: bool,
    /// Current session branch entries (used to detect memory facts recorded in the branch).
    pub branch_entries: &'a [SessionEntry],
    /// How often a summary request that failed for a passing reason is sent again.
    pub retry: SummaryRetryPolicy,
    /// Optional authority revalidation hook checked before each summary request.
    pub assert_authority: Option<&'a CliAuthorityCheck>,
    /// Ends the waits between two attempts.
    pub signal: CancelSignal,
    /// Ends the request in flight.
    pub abort: AbortHandle,
}

/// A summary that may replace the history it covers.
#[derive(Debug, Clone, PartialEq)]
pub struct WrittenSummary {
    /// Its text, with the files read and changed.
    pub text: String,
    /// What it cost.
    pub usage: Option<Usage>,
}

/// Runs compaction for a daemon chat, stripping memory facts from the summarizer input and
/// discarding any summary that restates a told or removed fact (`compactWithoutMemoryFacts`).
/// `Ok(None)` when it was stopped or discarded.
pub async fn compact_without_memory_facts(input: CompactionInput<'_>) -> Result<Option<WrittenSummary>, String> {
    let CompactionInput { runtime, model, preparation, .. } = input;
    let allowed = || input.assert_authority.map_or(Ok(()), |check| check());
    allowed()?;
    let mut facts = memory_fact_lines_in_branch(input.branch_entries);
    facts.extend(input.told_facts.iter().cloned());
    facts.extend(input.approved_facts.iter().cloned());
    let transport = Transport {
        runtime,
        api_key: input.api_key,
        stable_head: input.cached_prefix.and_then(|(prefix, _)| prefix.stable_head.clone()),
        abort: input.abort.clone(),
    };
    let now = SystemClock::new().now_ms() as f64;
    let cached = match input.cached_prefix {
        Some((prefix, last_reply))
            if facts.is_empty() && prefix_continues_context(&prefix.request, model, Some(last_reply)) =>
        {
            let continued = summary_on_cached_prefix(CachedPrefixSummaryRequest {
                prefix: &prefix.request,
                model,
                file_ops: &preparation.file_ops,
                reserve_tokens: preparation.settings.reserve_tokens,
                signal: &input.signal,
                custom_instructions: None,
                tail_shortened: input.tail_shortened,
                approved_memory_facts: None,
                now,
                runtime: &transport,
            })
            .await;
            let Ok(continued) = continued else { return Ok(None) };
            continued.map(|summary| WrittenSummary { text: summary.summary, usage: summary.usage })
        }
        _ => None,
    };
    let written = match cached {
        Some(written) => written,
        None => {
            allowed()?;
            let without_facts =
                |messages: &[AgentMessage]| compact_messages_for_llm_summary(&without_memory_facts(messages));
            let filtered = Preparation {
                messages_to_summarize: without_facts(&preparation.messages_to_summarize),
                turn_prefix_messages: without_facts(&preparation.turn_prefix_messages),
                ..preparation.clone()
            };
            let context = SummaryRequestContext {
                runtime: &transport,
                ids: &RandomIds,
                retry: &input.retry,
                callbacks: &SummaryRetryCallbacks::default(),
                model,
                custom_instructions: None,
                thinking_level: input.thinking_level,
                signal: &input.signal,
                now,
                local_compiler: Some(&local_compiler(redact_model_text)),
            };
            let result = compact(&filtered, context).await.map_err(|error| error.message)?;
            WrittenSummary { text: result.summary, usage: result.usage }
        }
    };
    let kept = without_stated_memory_facts(&written.text, &facts);
    if kept.restated || input.signal.is_cancelled() {
        return Ok(None);
    }
    if kept.text.trim().is_empty() {
        return Err("The summary was empty.".to_owned());
    }
    Ok(Some(WrittenSummary { text: kept.text, usage: written.usage }))
}

/// The turn's own provider connection as the summary transport.
struct Transport<'a> {
    runtime: &'a CliModelRuntime,
    api_key: Option<&'a str>,
    stable_head: Option<String>,
    abort: AbortHandle,
}

impl Transport<'_> {
    async fn send(
        &self,
        model: &Model,
        messages: Vec<Message>,
        options: SimpleStreamOptions,
        stable_head: Option<String>,
    ) -> Result<AssistantMessage, AgentError> {
        let resolved =
            self.runtime.resolve_runtime_from_context(&model.provider, &model.id).map_err(AgentError::new)?;
        let options = SimpleStreamOptions { api_key: self.api_key.map(str::to_owned), ..options };
        let abort = self.abort.clone();
        let task = tokio::task::spawn_blocking(move || {
            let mark_head: Option<Box<PayloadFn>> = stable_head.map(|head| {
                Box::new(move |payload: &Value, model: &Model| {
                    let sent_to = CacheModel { id: Some(&model.id), name: Some(&model.name) };
                    with_prompt_cache_breakpoints_payload(payload, &model.api, Some(head.as_str()), sent_to)
                }) as Box<PayloadFn>
            });
            let context = Context { system_prompt: None, messages, tools: None };
            resolved.stream_simple(&context, &options, abort, None, mark_head.as_deref())
        });
        task.await.map_err(|error| AgentError::new(error.to_string()))?.map_err(AgentError::new)
    }
}

#[async_trait]
impl SummaryRuntimePort for Transport<'_> {
    async fn complete_summary(
        &self,
        request: CompletionRequest,
        meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        let mut messages = vec![Message::System(SystemMessage {
            content: MessageContent::Text(request.system_prompt),
            sections: None,
            tools_added: None,
            tools_removed: None,
            timestamp: 0.0,
        })];
        messages.extend(request.messages);
        let options = SimpleStreamOptions {
            max_tokens: Some(request.max_tokens),
            temperature: request.temperature,
            reasoning: request.reasoning,
            session_id: meta.session_id,
            cache_retention: meta.cache_retention.map(|retention| retention.to_pi()),
            ..SimpleStreamOptions::default()
        };
        self.send(&request.model, messages, options, None).await.map(refuse_part_of_a_summary)
    }

    async fn complete_continuation(&self, request: ContinuationRequest) -> Result<AssistantMessage, AgentError> {
        self.send(&request.model, request.messages, request.options.stream, self.stable_head.clone()).await
    }
}

/// `getSummarizationFailure`: half a summary, a tool call or nothing at all would replace the history
/// it was asked to describe.
fn refuse_part_of_a_summary(mut reply: AssistantMessage) -> AssistantMessage {
    let refusal = match reply.stop_reason {
        StopReason::Aborted | StopReason::Error => return reply,
        StopReason::Length => "the generation hit the token cap and the summary is incomplete",
        _ if reply.content.iter().any(|part| matches!(part, Content::ToolCall(_))) => {
            "the model called a tool instead of writing a summary"
        }
        _ if assistant_text(&reply).trim().is_empty() => "the model wrote no summary",
        _ => return reply,
    };
    reply.stop_reason = StopReason::Error;
    reply.error_message = Some(refusal.to_owned());
    reply
}
