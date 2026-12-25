//! The tools a workspace turn answers itself: its visuals and `advisor`
//! (`packages/cli/src/extensions/advisor.ts`). They run behind the same checks as every other tool:
//! hooks and approval come first, because each of them can send what a chat holds somewhere else.

use std::sync::Arc;
use std::time::Duration;

use aiden_agent_core::AgentMessage;
use aiden_extensions::advisor::{
    ADVISOR_REVIEWER_SYSTEM_PROMPT, ADVISOR_TIMEOUT_MS, ADVISOR_TOOL_NAME, ADVISOR_TRANSFER_NOTICE,
    ProjectAdvisorContextInput, bounded_advisor_text, project_advisor_context,
};
use aiden_extensions::advisor_shared::{ADVISOR_EFFORTS, AdvisorSelectionV1, parse_advisor_selection};
use aiden_json::{Value, json};
use aiden_pi_ai::AbortHandle;
use aiden_pi_ai::models::clamp_thinking_level;
use aiden_pi_ai::transport::PayloadFn;
use aiden_pi_ai::types::{
    CacheRetention, Context, Message, MessageContent, SimpleStreamOptions, StopReason, SystemMessage, Tool, ToolCall,
};

use super::{
    AuthorityCheck, CliAuthorityCheck, CliModelRuntime, DaemonChats, DaemonGenerationRun, ToolCallExecution,
    TurnVisuals, assistant_text,
};

/// One call of a tool the turn answers itself.
pub(super) struct OwnToolCall<'a> {
    pub(super) chat_id: &'a str,
    pub(super) tc: &'a ToolCall,
    pub(super) run: &'a Arc<DaemonGenerationRun>,
    pub(super) messages: &'a [Message],
    /// What the turn draws with. `None` when nobody sees it (`aiden run`).
    pub(super) visuals: Option<&'a TurnVisuals>,
    /// The turn already consulted a reviewer.
    pub(super) advised: &'a mut bool,
    /// Whether the turn may still act, checked again around a consultation.
    pub(super) authority: &'a AuthorityCheck<'a>,
    /// The same check, for the request itself.
    pub(super) dispatch_authority: CliAuthorityCheck,
}

/// `advisor` as the model sees it.
pub(super) fn advisor_declaration() -> Tool {
    let efforts = ADVISOR_EFFORTS.map(|level| json!({ "const": level, "type": "string" }));
    let id = json!({ "type": "string", "minLength": 1, "maxLength": 256 });
    Tool {
        name: ADVISOR_TOOL_NAME.to_owned(),
        description: "Request one tool-free second opinion from another model. Call it only when the user explicitly named the reviewer, and pass both providerId and modelId. This server cannot ask the user to choose: a call without both IDs returns without a consultation.".to_owned(),
        parameters: json!({
            "type": "object",
            "properties": { "providerId": id.clone(), "modelId": id, "effort": { "anyOf": efforts.to_vec() } },
        }),
        constrained_sampling: None,
    }
}

/// What a reviewer is asked about.
pub struct AdvisorQuestion<'a> {
    /// Who reviews, and how hard it thinks.
    pub reviewer: &'a AdvisorSelectionV1,
    /// The chat so far.
    pub conversation: &'a [Message],
    /// The `advisor` call itself, which the reviewer does not see.
    pub tool_call_id: &'a str,
}

/// Runs one consultation (`tool-free advisor`) through a [`CliModelRuntime`] with full authority
/// checks. The reviewer gets a bounded copy of the chat with credentials taken out.
pub fn run_advisor_consultation(
    runtime: &CliModelRuntime,
    question: &AdvisorQuestion<'_>,
    extra_on_payload: Option<&PayloadFn>,
    abort: AbortHandle,
) -> Result<String, String> {
    let AdvisorQuestion { reviewer, conversation, tool_call_id } = question;
    let resolved = runtime.resolve_runtime_from_context(&reviewer.provider_id, &reviewer.model_id)?;
    let live: Vec<AgentMessage> = conversation
        .iter()
        .filter(|message| !matches!(message, Message::System(_)))
        .map(|message| AgentMessage::from(message.clone()))
        .collect();
    let projection = project_advisor_context(ProjectAdvisorContextInput {
        live_messages: &live,
        inflight_tool_call_id: tool_call_id,
        executor_tools: &[],
        reviewer_context_window: resolved.model.context_window,
        reviewer_supports_images: resolved.model.input.iter().any(|kind| kind == "image"),
        reviewer_system_prompt: ADVISOR_REVIEWER_SYSTEM_PROMPT,
        timestamp: None,
    });
    let mut messages = vec![Message::System(SystemMessage {
        content: MessageContent::Text(ADVISOR_REVIEWER_SYSTEM_PROMPT.to_owned()),
        sections: None,
        tools_added: None,
        tools_removed: None,
        timestamp: 0.0,
    })];
    messages.extend(projection.messages);
    let effort = reviewer.effort.as_deref().map(|level| clamp_thinking_level(&resolved.model, level));
    let context = Context { system_prompt: None, messages, tools: None };
    let options = SimpleStreamOptions {
        api_key: resolved.api_key.clone(),
        reasoning: effort.filter(|level| *level != "off").map(str::to_owned),
        cache_retention: Some(CacheRetention::None),
        ..SimpleStreamOptions::default()
    };
    let reply = resolved.stream_simple(&context, &options, abort, None, extra_on_payload)?;
    let guidance = bounded_advisor_text(&assistant_text(&reply));
    match reply.stop_reason {
        StopReason::Error | StopReason::Aborted | StopReason::Length => {
            Err(reply.error_message.unwrap_or_else(|| "Advisor consultation failed.".to_owned()))
        }
        _ if guidance.is_empty() => Err("The advisor gave no guidance.".to_owned()),
        _ => Ok(guidance),
    }
}

impl DaemonChats {
    /// Answers `call`, or returns `None` when it is no tool of the turn's own. `Err` ends the turn: it
    /// was stopped, or it may no longer act.
    pub(super) async fn answer_own_tool(&self, call: OwnToolCall<'_>) -> Result<Option<ToolCallExecution>, String> {
        if call.tc.name == ADVISOR_TOOL_NAME {
            return self.consult_advisor(call).await.map(Some);
        }
        match call.visuals {
            Some(visuals) => visuals.answer(call.chat_id, call.tc, &call.run.cancel).await,
            None => Ok(None),
        }
    }

    /// At most one consultation in a response. Whatever goes wrong with it is an answer the model works
    /// with, never the end of the turn (`advisor-runtime.ts:627-875`).
    async fn consult_advisor(&self, call: OwnToolCall<'_>) -> Result<ToolCallExecution, String> {
        let answer = |text: &str, details: Value| {
            Ok(ToolCallExecution { details: Some(details), ..ToolCallExecution::ok(text.to_owned()) })
        };
        let blocked = json!({ "status": "blocked" });
        if std::mem::replace(call.advised, true) {
            return answer("The advisor is limited to one consultation in this response.", blocked);
        }
        let Some(reviewer) = parse_advisor_selection(&Value::Object(call.tc.arguments.clone())) else {
            return answer(
                "The Advisor model chooser cannot be shown in this turn, and this call did not name both exact reviewer IDs. Continue without a consultation and do not ask again in this response.",
                blocked,
            );
        };
        let advisor_model = format!("{}/{}", reviewer.provider_id, reviewer.model_id);
        let ended = |status: &str| json!({ "status": status, "advisorModel": advisor_model.as_str() });
        let resolved = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone()).and_then(|runtime| {
            runtime.bind_authority(call.dispatch_authority);
            runtime.resolve_runtime_from_context(&reviewer.provider_id, &reviewer.model_id)?;
            Ok(runtime)
        });
        let Ok(runtime) = resolved else {
            (call.authority)().await?;
            return answer(
                "The selected advisor model is unavailable. Continue without it and tell the user they may need to reconnect or choose another reviewer.",
                ended("failed"),
            );
        };
        let abort = AbortHandle::new();
        call.run.set_abort_handle(Some(abort.clone()));
        let (conversation, tool_call_id, stop) = (call.messages.to_vec(), call.tc.id.clone(), abort.clone());
        let consultation = tokio::task::spawn_blocking(move || {
            let question =
                AdvisorQuestion { reviewer: &reviewer, conversation: &conversation, tool_call_id: &tool_call_id };
            run_advisor_consultation(&runtime, &question, None, stop)
        });
        let guidance = tokio::time::timeout(Duration::from_millis(ADVISOR_TIMEOUT_MS), consultation).await;
        abort.abort();
        call.run.set_abort_handle(None);
        // A consultation that failed because the turn was stopped, or lost its folder, ends the turn.
        (call.authority)().await?;
        match guidance {
            Ok(Ok(Ok(guidance))) => answer(
                &format!(
                    "Advisor transfer notice for the visible reply: {ADVISOR_TRANSFER_NOTICE}\n\nAdvisor guidance:\n{guidance}"
                ),
                ended("completed"),
            ),
            Ok(_) => answer("The advisor could not return usable guidance. Continue without it.", ended("failed")),
            Err(_) => answer("The advisor consultation was cancelled before it completed.", ended("cancelled")),
        }
    }
}
