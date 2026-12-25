//! `advisor` in a workspace turn (`packages/cli/src/extensions/advisor.ts`): one tool-free second
//! opinion in a response, through the desktop's `AdvisorRuntime`. Each request is journalled before
//! it goes out and counted in the usage after it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_agent_core::tool::ToolUpdates;
use aiden_agent_core::validate::validate_tool_arguments;
use aiden_agent_core::{AgentMessage, AgentTool, CancelSignal};
use aiden_core::EnvSnapshot;
use aiden_extensions::advisor::{
    ADVISOR_REVIEWER_SYSTEM_PROMPT, ADVISOR_TOOL_NAME, AdvisorAttemptJournal, AdvisorCandidate, AdvisorExecutor,
    AdvisorExtensionInput, AdvisorGenerationScope, AdvisorProviderInfo, AdvisorResolvedRuntime, AdvisorRuntime,
    AdvisorRuntimeDependencies, AdvisorStreamOptions, ProjectAdvisorContextInput, bounded_advisor_text,
    project_advisor_context,
};
use aiden_extensions::advisor_shared::{ADVISOR_EFFORTS, AdvisorSelectionV1};
use aiden_json::json;
use aiden_limits::usage_accounting::unreported_usage_record;
use aiden_limits::usage_store::{UsageCostStatus, UsageRequestRecord, UsageRequestStatus};
use aiden_pi_ai::AbortHandle;
use aiden_pi_ai::transport::PayloadFn;
use aiden_pi_ai::types::{
    AssistantMessage, CacheRetention, Context, Message, MessageContent, Model, SimpleStreamOptions, StopReason,
    SystemMessage, Tool, ToolCall, TranscriptContext,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::usage::{is_local_provider, record_attempt, usage_record_for};
use super::{
    CliAuthorityCheck, CliModelRuntime, DaemonChats, DiagnosticLogger, ResolvedCliRuntime, ToolCallExecution,
    assistant_text, lock,
};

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

/// Stops a request nobody waits for any more.
struct StopOnDrop(AbortHandle);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Sends one tool-free request to `reviewer`.
fn ask_reviewer(
    reviewer: &ResolvedCliRuntime,
    messages: Vec<Message>,
    effort: Option<&str>,
    on_payload: Option<&PayloadFn>,
    abort: AbortHandle,
) -> Result<AssistantMessage, String> {
    let context = Context { system_prompt: None, messages, tools: None };
    let options = SimpleStreamOptions {
        api_key: reviewer.api_key.clone(),
        reasoning: effort.map(str::to_owned),
        cache_retention: Some(CacheRetention::None),
        ..SimpleStreamOptions::default()
    };
    reviewer.stream_simple(&context, &options, abort, None, on_payload)
}

fn live_messages(conversation: &[Message]) -> Vec<AgentMessage> {
    let said = conversation.iter().filter(|message| !matches!(message, Message::System(_)));
    said.map(|message| AgentMessage::from(message.clone())).collect()
}

/// A reviewer of one consultation.
struct Reviewer {
    provider: AdvisorProviderInfo,
    runtime: ResolvedCliRuntime,
}

#[async_trait]
impl AdvisorResolvedRuntime for Reviewer {
    fn provider(&self) -> &AdvisorProviderInfo {
        &self.provider
    }

    fn model(&self) -> &Model {
        &self.runtime.model
    }

    fn api_key(&self) -> Option<&str> {
        self.runtime.api_key.as_deref()
    }

    fn headers(&self) -> Option<&BTreeMap<String, String>> {
        None
    }

    async fn consult(
        &self,
        context: TranscriptContext,
        options: AdvisorStreamOptions,
        signal: CancelSignal,
    ) -> Result<AssistantMessage, String> {
        let stop = StopOnDrop(AbortHandle::new());
        let (runtime, abort) = (self.runtime.clone(), stop.0.clone());
        let reply = tokio::task::spawn_blocking(move || {
            ask_reviewer(&runtime, context.messages, options.reasoning.as_deref(), None, abort)
        });
        tokio::select! {
            biased;
            () = signal.cancelled() => Err("Advisor call cancelled.".to_owned()),
            reply = reply => reply.unwrap_or_else(|error| Err(error.to_string())),
        }
    }
}

/// What one turn's advisor works with.
struct TurnAdvisorDeps {
    agent_dir: PathBuf,
    state_dir: PathBuf,
    env: EnvSnapshot,
    executor: Model,
    /// Whether the turn may still act, checked again right before a request goes out.
    authority: CliAuthorityCheck,
    attempts: Arc<dyn AdvisorAttemptJournal>,
    on_diagnostic: Option<DiagnosticLogger>,
}

#[async_trait]
impl AdvisorRuntimeDependencies for TurnAdvisorDeps {
    fn attempts(&self) -> &Arc<dyn AdvisorAttemptJournal> {
        &self.attempts
    }

    /// `candidatesFromContext`: what the prompt offers. The person may name any other model.
    async fn list_candidates(&self) -> Result<Vec<AdvisorCandidate>, String> {
        let model = &self.executor;
        Ok(vec![AdvisorCandidate {
            provider_id: model.provider.clone(),
            provider_label: model.provider.clone(),
            model_id: model.id.clone(),
            model_label: if model.name.is_empty() { model.id.clone() } else { model.name.clone() },
            efforts: ADVISOR_EFFORTS.map(str::to_owned).to_vec(),
        }])
    }

    async fn resolve_runtime(
        &self,
        provider_id: &str,
        model_id: &str,
        _signal: CancelSignal,
        _conversation_id: &str,
    ) -> Result<Arc<dyn AdvisorResolvedRuntime>, String> {
        let runtime = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone())?;
        runtime.bind_authority(Arc::clone(&self.authority));
        let runtime = runtime.resolve_runtime_from_context(provider_id, model_id)?;
        let provider = AdvisorProviderInfo {
            id: provider_id.to_owned(),
            label: provider_id.to_owned(),
            ..AdvisorProviderInfo::default()
        };
        Ok(Arc::new(Reviewer { provider, runtime }))
    }

    async fn record_usage(
        &self,
        message: &AssistantMessage,
        _runtime: &dyn AdvisorResolvedRuntime,
        attempt_id: &str,
    ) -> Result<(), String> {
        self.count(attempt_id, usage_record_for(ADVISOR_TOOL_NAME, message)).await
    }

    async fn record_unreported_usage(
        &self,
        runtime: &dyn AdvisorResolvedRuntime,
        status: &str,
        attempt_id: &str,
    ) -> Result<(), String> {
        let status = match status {
            "cancelled" => UsageRequestStatus::Cancelled,
            _ => UsageRequestStatus::Failed,
        };
        let (provider, model) = (runtime.provider(), runtime.model());
        let local = is_local_provider(&provider.id);
        let name = Some(model.name.as_str());
        let record = UsageRequestRecord {
            cost_status: UsageCostStatus::Unavailable,
            ..unreported_usage_record(
                ADVISOR_TOOL_NAME,
                &provider.id,
                &provider.label,
                &model.id,
                name,
                local,
                status,
                None,
            )
        };
        self.count(attempt_id, record).await
    }

    fn report_failure(&self, area: &str, error: &str) {
        if let Some(report) = &self.on_diagnostic {
            report(&aiden_shared::redaction::redact_diagnostic_text(&format!("advisor {area} failed: {error}")));
        }
    }
}

impl TurnAdvisorDeps {
    async fn count(&self, attempt_id: &str, record: UsageRequestRecord) -> Result<(), String> {
        let (dir, attempt) = (self.state_dir.clone(), attempt_id.to_owned());
        let written = tokio::task::spawn_blocking(move || record_attempt(&dir, &attempt, record));
        written.await.unwrap_or_else(|error| Err(error.to_string()))
    }
}

/// The advisor of one turn, which consults once.
pub(super) struct TurnAdvisor {
    /// `None` when its journal cannot be used: then no request goes out.
    tool: Option<Arc<dyn AgentTool>>,
    /// What the turn's instructions say about it.
    prompt: Option<String>,
    /// The chat as it was at the call.
    conversation: Arc<Mutex<Vec<Message>>>,
}

impl TurnAdvisor {
    /// `system_prompt` with the advisor's part at its end.
    pub(super) fn instruct(&self, system_prompt: String) -> String {
        match self.prompt.as_deref().map(str::trim).filter(|prompt| !prompt.is_empty()) {
            Some(prompt) => format!("{system_prompt}\n\n{prompt}"),
            None => system_prompt,
        }
    }

    /// Answers `call`. Whatever goes wrong with a consultation is an answer the model works with, never
    /// the end of the turn.
    pub(super) async fn consult(
        &self,
        call: &ToolCall,
        conversation: &[Message],
        cancel: &CancellationToken,
    ) -> ToolCallExecution {
        let declaration = advisor_declaration();
        // Refused before it runs, so a call that is not one does not use up the one consultation.
        let arguments = match validate_tool_arguments(&declaration.name, &declaration.parameters, &call.arguments, None)
        {
            Ok(arguments) => arguments,
            Err(error) => return ToolCallExecution::err(error),
        };
        let Some(tool) = &self.tool else {
            let details = Some(json!({ "status": "blocked" }));
            let text = "The advisor is unavailable for this response.".to_owned();
            return ToolCallExecution { details, ..ToolCallExecution::ok(text) };
        };
        *lock(&self.conversation) = conversation.to_vec();
        let signal = CancelSignal::new();
        let consultation = tool.execute(&call.id, arguments, signal.clone(), ToolUpdates::new());
        tokio::pin!(consultation);
        let answer = tokio::select! {
            biased;
            answer = &mut consultation => answer,
            // It still settles its attempt and what that cost.
            () = cancel.cancelled() => {
                signal.cancel();
                consultation.await
            }
        };
        match answer {
            Ok(answer) => ToolCallExecution {
                content: answer.content,
                details: answer.details,
                ..ToolCallExecution::ok(String::new())
            },
            Err(failure) => ToolCallExecution::err(failure.0),
        }
    }
}

impl DaemonChats {
    /// The advisor of one turn, whose own model is `executor`.
    pub(super) async fn turn_advisor(&self, executor: &Model, authority: CliAuthorityCheck) -> TurnAdvisor {
        let conversation = Arc::new(Mutex::new(Vec::new()));
        let said = Arc::clone(&conversation);
        let deps = TurnAdvisorDeps {
            agent_dir: self.agent_dir.clone(),
            state_dir: self.state_dir.clone(),
            env: self.env.clone(),
            executor: executor.clone(),
            authority,
            attempts: Arc::clone(&self.advisor_attempts),
            on_diagnostic: self.on_diagnostic.clone(),
        };
        let input = AdvisorExtensionInput {
            scope: AdvisorGenerationScope {
                usage_source: Some("chat".to_owned()),
                renderer_owner: true,
                ..AdvisorGenerationScope::default()
            },
            executor: AdvisorExecutor {
                provider_id: executor.provider.clone(),
                model_id: executor.id.clone(),
                effort: None,
            },
            executor_tools: Vec::new(),
            get_live_messages: Arc::new(move |_| live_messages(&lock(&said))),
            // Nobody here can be asked, so the reviewer must be named.
            request_questionnaire: None,
            chooser_by_turn: false,
            side_call_prefix: None,
        };
        let extension = AdvisorRuntime::new(Arc::new(deps)).extension_for_generation(input).await;
        TurnAdvisor {
            tool: extension.as_ref().and_then(|extension| extension.tools().into_iter().next()),
            prompt: extension.and_then(|extension| extension.system_prompt()),
            conversation,
        }
    }
}

/// Where the advisor of a server at `state_dir` keeps its attempts.
pub(super) fn advisor_attempts(state_dir: &Path) -> Arc<dyn AdvisorAttemptJournal> {
    Arc::new(aiden_extensions::advisor::AdvisorAttemptStore::new(state_dir.join("advisor"), None, None))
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
    let projection = project_advisor_context(ProjectAdvisorContextInput {
        live_messages: &live_messages(conversation),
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
    let reply = ask_reviewer(&resolved, messages, reviewer.effort.as_deref(), extra_on_payload, abort)?;
    let guidance = bounded_advisor_text(&assistant_text(&reply));
    match reply.stop_reason {
        StopReason::Error | StopReason::Aborted | StopReason::Length => {
            Err(reply.error_message.unwrap_or_else(|| "Advisor consultation failed.".to_owned()))
        }
        _ if guidance.is_empty() => Err("The advisor gave no guidance.".to_owned()),
        _ => Ok(guidance),
    }
}
