//! Ports main/services/approval-judge/model-complete.ts
//!
//! The judge's one model call, on a resolved model runtime: no tools, a short reply, no retries,
//! no prompt cache. Every response is accounted as "approval-judge" usage and its cost counts
//! toward the run's spending limit.

use std::sync::Arc;

use aiden_core::Clock;
use aiden_limits::usage_accounting::{
    AccountingProvider, assistant_usage_record, is_local_model_provider, unreported_usage_record,
};
use aiden_limits::usage_store::{UsageRequestRecord, UsageRequestStatus};
use aiden_pi_ai::event::{AbortHandle, AssistantMessageEvent, EventStream};
use aiden_pi_ai::types::{
    AssistantMessage, CacheRetention, Content, Context, Message, MessageContent, Model, SimpleStreamOptions,
    StopReason, UserMessage,
};

use crate::approval_judge::{ApprovalJudgeComplete, ApprovalJudgeRequest};
use crate::coordinator::AbortSignal;

/// `Pick<Models, "streamSimple">`.
pub trait JudgeStreams: Send + Sync {
    /// `streamSimple(model, context, options)`.
    fn stream_simple(
        &self,
        model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
    ) -> Result<EventStream, String>;
}

/// `ApprovalJudgeRuntime`.
pub struct ApprovalJudgeRuntime {
    /// The judge model.
    pub model: Model,
    /// The provider it belongs to.
    pub provider: AccountingProvider,
    /// Its key, when the caller resolved one.
    pub api_key: Option<String>,
    /// Extra headers.
    pub headers: Vec<(String, Option<String>)>,
    /// The transport.
    pub streams: Arc<dyn JudgeStreams>,
    /// The clock its messages are stamped with.
    pub clock: Arc<dyn Clock>,
}

/// `ApprovalJudgeAccounting`.
pub struct ApprovalJudgeAccounting {
    /// Usage → the usage list ("approval-judge").
    pub record_usage: Arc<dyn Fn(UsageRequestRecord) + Send + Sync>,
    /// The response's cost → the run's spending limit.
    pub count_spend: Arc<dyn Fn(&AssistantMessage) + Send + Sync>,
}

fn reply_text(message: &AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|content| match content {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

/// `oneOffCallOptions`: a call that runs once never writes a prompt cache.
pub fn one_off(
    context: &Context,
    request: &ApprovalJudgeRequest,
    api_key: Option<String>,
    headers: Vec<(String, Option<String>)>,
) -> SimpleStreamOptions {
    let _ = context;
    SimpleStreamOptions {
        api_key,
        temperature: Some(0.0),
        sampling_params: None,
        max_tokens: Some(f64::from(request.max_tokens)),
        cache_retention: Some(CacheRetention::None),
        session_id: None,
        headers,
        metadata: None,
        tool_choice: None,
        reasoning: None,
        thinking_budgets: None,
        user_agent: None,
    }
}

/// `approvalJudgeComplete`.
pub fn approval_judge_complete(
    runtime: Arc<ApprovalJudgeRuntime>,
    accounting: Arc<ApprovalJudgeAccounting>,
) -> Arc<dyn ApprovalJudgeComplete> {
    Arc::new(JudgeComplete { runtime, accounting })
}

struct JudgeComplete {
    runtime: Arc<ApprovalJudgeRuntime>,
    accounting: Arc<ApprovalJudgeAccounting>,
}

impl ApprovalJudgeComplete for JudgeComplete {
    fn complete(&self, request: &ApprovalJudgeRequest, signal: &AbortSignal) -> Result<String, String> {
        let runtime = &self.runtime;
        let context = Context {
            system_prompt: Some(request.system_prompt.clone()),
            messages: vec![Message::User(UserMessage {
                content: MessageContent::Blocks(vec![Content::text(request.prompt.clone())]),
                timestamp: runtime.clock.now_ms() as f64,
            })],
            tools: None,
        };
        let options = one_off(&context, request, runtime.api_key.clone(), runtime.headers.clone());
        let stream = runtime.streams.stream_simple(&runtime.model, &context, &options);
        let message = match stream {
            Ok(stream) => {
                // The signal aborts the request itself (TS passes it to `streamSimple`).
                let abort: AbortHandle = stream.abort_handle();
                let abort_id = signal.add_listener({
                    let abort = abort.clone();
                    move || abort.abort()
                });
                if signal.aborted() {
                    abort.abort();
                }
                let message = terminal_message(stream);
                signal.remove_listener(abort_id);
                message
            }
            Err(error) => {
                (self.accounting.record_usage)(unreported_usage_record(
                    "approval-judge",
                    &runtime.provider.id,
                    &runtime.provider.label,
                    &runtime.model.id,
                    Some(&runtime.model.name),
                    is_local_model_provider(&runtime.provider),
                    if signal.aborted() { UsageRequestStatus::Cancelled } else { UsageRequestStatus::Failed },
                    Some(runtime.clock.now_ms() as f64),
                ));
                return Err(error);
            }
        };
        let message = match message {
            Some(message) => message,
            None => {
                (self.accounting.record_usage)(unreported_usage_record(
                    "approval-judge",
                    &runtime.provider.id,
                    &runtime.provider.label,
                    &runtime.model.id,
                    Some(&runtime.model.name),
                    is_local_model_provider(&runtime.provider),
                    if signal.aborted() { UsageRequestStatus::Cancelled } else { UsageRequestStatus::Failed },
                    Some(runtime.clock.now_ms() as f64),
                ));
                return Err("The approval judge ended without a reply.".to_owned());
            }
        };
        (self.accounting.count_spend)(&message);
        (self.accounting.record_usage)(assistant_usage_record(
            &message,
            &runtime.provider,
            &runtime.model,
            "approval-judge",
        ));
        if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
            return Err(message.error_message.clone().filter(|message| !message.is_empty()).unwrap_or_else(|| {
                format!(
                    "The approval judge {}.",
                    if message.stop_reason == StopReason::Aborted { "aborted" } else { "failed" }
                )
            }));
        }
        Ok(reply_text(&message))
    }
}

fn terminal_message(mut stream: EventStream) -> Option<AssistantMessage> {
    while let Some(event) = stream.next_event() {
        match event {
            AssistantMessageEvent::Done { message, .. } | AssistantMessageEvent::Error { error: message, .. } => {
                return Some(message);
            }
            _ => {}
        }
    }
    None
}
