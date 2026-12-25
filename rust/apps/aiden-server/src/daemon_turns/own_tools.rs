//! The tools a workspace turn answers itself: `render_ui`, `render_artifact` and `advisor`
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
use aiden_genui_core::aiden_ui::compile::{CompileAumOptions, compile_aum};
use aiden_genui_core::aiden_ui::fallback_text::FallbackTextOptions;
use aiden_genui_core::aiden_ui::types::{AIDEN_UI_CATALOG_VERSION, AIDEN_UI_LIMITS, ChatUiVisualV1};
use aiden_json::{Value, json};
use aiden_pi_ai::AbortHandle;
use aiden_pi_ai::models::clamp_thinking_level;
use aiden_pi_ai::transport::PayloadFn;
use aiden_pi_ai::types::{
    CacheRetention, Context, Message, MessageContent, SimpleStreamOptions, StopReason, SystemMessage, Tool, ToolCall,
};
use aiden_remote_host::visuals::{ServerArtifactsOptions, ServerArtifactsTools};
use sha2::{Digest as _, Sha256};
use tokio_util::sync::CancellationToken;

use super::{
    AuthorityCheck, CliAuthorityCheck, CliModelRuntime, DaemonChats, DaemonGenerationRun, ToolCallExecution,
    assistant_text, ui_visual_result_text,
};

/// One call of a tool the turn answers itself.
pub(super) struct OwnToolCall<'a> {
    pub(super) chat_id: &'a str,
    pub(super) tc: &'a ToolCall,
    pub(super) run: &'a Arc<DaemonGenerationRun>,
    pub(super) messages: &'a [Message],
    /// Someone sees this chat. Nobody sees what `aiden run` would draw.
    pub(super) shows_visuals: bool,
    pub(super) ui_visuals: &'a mut Vec<(String, ChatUiVisualV1)>,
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
        match call.tc.name.as_str() {
            "render_artifact" if call.shows_visuals => {
                self.render_artifact(call.chat_id, call.tc, &call.run.cancel).await.map(Some)
            }
            "render_ui" if call.shows_visuals => Ok(Some(render_ui(call.chat_id, call.tc, call.ui_visuals))),
            ADVISOR_TOOL_NAME => self.consult_advisor(call).await.map(Some),
            _ => Ok(None),
        }
    }

    async fn render_artifact(
        &self,
        chat_id: &str,
        tc: &ToolCall,
        cancel: &CancellationToken,
    ) -> Result<ToolCallExecution, String> {
        let text = |key: &str| tc.arguments.get(key).and_then(Value::as_str).map(str::to_owned);
        let title = text("title").unwrap_or_else(|| "Artifact".to_owned());
        let html = text("html").unwrap_or_default();
        let layout = text("layout");
        let artifacts = ServerArtifactsTools::new(
            self.state_dir.clone(),
            ServerArtifactsOptions {
                library_dir: self.state_dir.join("generative-ui"),
                visuals: None,
                find_browser: None,
                render: None,
                library_cache: None,
            },
        );
        let signal = aiden_genui_core::snapshot_core::CancelSignal::new();
        let (stopping, stopped) = (signal.clone(), cancel.clone());
        let watch = tokio::spawn(async move {
            stopped.cancelled().await;
            stopping.abort();
        });
        let (chat_id, tool_call_id) = (chat_id.to_owned(), tc.id.clone());
        let rendered = tokio::task::spawn_blocking(move || {
            artifacts.render_artifact(&chat_id, &tool_call_id, &title, &html, layout.as_deref(), Some(signal))
        })
        .await;
        watch.abort();
        Ok(match rendered.map_err(|e| e.to_string())? {
            Ok(shown) => ToolCallExecution::ok(shown.text),
            Err(error) => ToolCallExecution::err(error),
        })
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

fn render_ui(chat_id: &str, tc: &ToolCall, ui_visuals: &mut Vec<(String, ChatUiVisualV1)>) -> ToolCallExecution {
    let title = tc.arguments.get("title").and_then(Value::as_str).unwrap_or("Visual");
    let markup = tc.arguments.get("markup").and_then(Value::as_str).unwrap_or("");
    let compiled = compile_aum(
        markup,
        CompileAumOptions {
            fallback: FallbackTextOptions { chart_tables: true, plain_tables: true },
            ..CompileAumOptions::default()
        },
    );
    let Some(tree) = compiled.tree else {
        return ToolCallExecution::err("Invalid visual markup.".to_owned());
    };
    let shown = ui_visuals.len() < AIDEN_UI_LIMITS.per_response;
    if shown {
        let digest = Sha256::digest(format!("{chat_id}\0{}", tc.id).as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let visual = ChatUiVisualV1 {
            version: 1,
            kind: "ui".to_owned(),
            id: format!("ui-{}", &hex[..40]),
            tool_call_id: Some(tc.id.clone()),
            title: title.to_owned(),
            catalog_version: AIDEN_UI_CATALOG_VERSION,
            tree,
            data_json: compiled.data_json,
            state: compiled.state,
            fallback_text: compiled.fallback_text.clone(),
            layout: None,
        };
        ui_visuals.push((tc.id.clone(), visual));
    }
    ToolCallExecution::ok(ui_visual_result_text(title, &compiled.fallback_text, shown))
}
