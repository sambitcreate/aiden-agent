//! Port of `main/services/ask-user-question-coordinator.ts` and
//! `main/services/ask-user-question-extension.ts`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_agent_runtime::RuntimeExtension;
use aiden_composer_core::ask_user_question::{
    ASK_USER_MAX_DESCRIPTION_LENGTH, ASK_USER_MAX_HEADER_LENGTH, ASK_USER_MAX_LABEL_LENGTH, ASK_USER_MAX_OPTIONS,
    ASK_USER_MAX_QUESTIONS, ASK_USER_MAX_TIMEOUT_SECONDS, ASK_USER_MIN_OPTIONS, ASK_USER_MIN_TIMEOUT_SECONDS,
    ASK_USER_QUESTION_TOOL_NAME, ASK_USER_UNATTENDED_TIMEOUT_SECONDS, AskUserQuestion, AskUserQuestionPrompt,
    AskUserQuestionResponse, build_ask_user_question_recap, format_ask_user_question_answers, format_iso_instant,
    normalize_ask_user_timeout_seconds, parse_ask_user_question_response, parse_ask_user_questions,
};
use aiden_core::{Clock, SystemClock};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::Content;
use aiden_tools::seam::{ExecutionMode, ReplayPolicy};
use async_trait::async_trait;
use tokio::sync::oneshot;

/// Stable extension identity (`ASK_USER_QUESTION_EXTENSION_ID`).
pub const ASK_USER_QUESTION_EXTENSION_ID: &str = "aiden.gui.ask-user-question";

const MAX_EXPIRED_PROMPTS: usize = 64;

/// Who settled a prompt: its owner or the host (`AskUserQuestionSettledBy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskUserQuestionSettledBy {
    /// Owner answered or closed it.
    Owner,
    /// Host ended it (deadline, Stop, closed window, quit).
    Host,
}

/// Result of `respond_with_outcome` (`AskUserQuestionRespondOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskUserQuestionRespondOutcome {
    /// Valid answer accepted.
    Answered,
    /// Prompt already timed out.
    Expired,
    /// Unknown prompt, wrong owner, already settled, or invalid answer.
    Rejected,
}

/// Request descriptor (`AskUserQuestionCoordinator.request`).
#[derive(Debug, Clone)]
pub struct QuestionRequestDescriptor {
    /// Stream id.
    pub stream_id: String,
    /// Provider tool call id.
    pub tool_call_id: String,
    /// Questions to present.
    pub questions: Vec<AskUserQuestion>,
    /// Optional deadline in ms.
    pub timeout_ms: Option<f64>,
}

/// Callback invoked to publish a prompt to the owner surface.
pub type PublishQuestionFn = Arc<dyn Fn(&AskUserQuestionPrompt) -> Result<(), String> + Send + Sync>;
/// Callback invoked once when a published prompt settles for any reason.
pub type WithdrawQuestionFn = Arc<dyn Fn(&str, &AskUserQuestionResponse, AskUserQuestionSettledBy) + Send + Sync>;
/// Callback invoked when a prompt is refused unpublished because its stream was detached first.
pub type ShortCircuitedQuestionFn = Arc<dyn Fn(&AskUserQuestionPrompt) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptPhase {
    Admitted,
    Publishing,
    Published,
    Settled,
}

struct PendingEntry {
    prompt: AskUserQuestionPrompt,
    owner_document_id: String,
    deadline_ms: Option<f64>,
    phase: PromptPhase,
    settled_while_publishing: Option<(AskUserQuestionResponse, AskUserQuestionSettledBy)>,
    tx: Option<oneshot::Sender<AskUserQuestionResponse>>,
    timer_abort: Option<tokio::task::AbortHandle>,
}

#[derive(Default)]
struct CoordinatorState {
    pending: BTreeMap<String, PendingEntry>,
    expired: BTreeMap<String, String>,
    expired_order: VecDeque<String>,
    detached_streams: BTreeSet<String>,
    stopped: bool,
}

impl CoordinatorState {
    fn remember_expired(&mut self, prompt_id: String, owner_document_id: String) {
        if !self.expired.contains_key(&prompt_id) {
            self.expired_order.push_back(prompt_id.clone());
        }
        self.expired.insert(prompt_id, owner_document_id);
        while self.expired.len() > MAX_EXPIRED_PROMPTS {
            if let Some(oldest) = self.expired_order.pop_front() {
                self.expired.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

/// `AskUserQuestionCoordinator`: coordinates one-shot, owner-bound questionnaire prompts with
/// optional deadlines, stream detach/rebind, and withdrawal callbacks.
#[derive(Clone)]
pub struct AskUserQuestionCoordinator {
    state: Arc<Mutex<CoordinatorState>>,
    publish: PublishQuestionFn,
    withdraw: Option<WithdrawQuestionFn>,
    on_short_circuited: Option<ShortCircuitedQuestionFn>,
    clock: Arc<dyn Clock>,
}

fn cancelled_response(prompt_id: &str) -> AskUserQuestionResponse {
    AskUserQuestionResponse { prompt_id: prompt_id.to_owned(), cancelled: true, answers: Vec::new(), timed_out: false }
}

fn timed_out_response(prompt_id: &str) -> AskUserQuestionResponse {
    AskUserQuestionResponse { prompt_id: prompt_id.to_owned(), cancelled: true, answers: Vec::new(), timed_out: true }
}

impl AskUserQuestionCoordinator {
    /// Creates a coordinator with the system clock.
    pub fn new(
        publish: PublishQuestionFn,
        withdraw: Option<WithdrawQuestionFn>,
        on_short_circuited: Option<ShortCircuitedQuestionFn>,
    ) -> Self {
        Self::with_clock(publish, withdraw, on_short_circuited, Arc::new(SystemClock::new()))
    }

    /// Creates a coordinator with an explicit clock (for deterministic deadline tests).
    pub fn with_clock(
        publish: PublishQuestionFn,
        withdraw: Option<WithdrawQuestionFn>,
        on_short_circuited: Option<ShortCircuitedQuestionFn>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self { state: Arc::new(Mutex::new(CoordinatorState::default())), publish, withdraw, on_short_circuited, clock }
    }

    fn call_withdraw(&self, prompt_id: &str, response: &AskUserQuestionResponse, by: AskUserQuestionSettledBy) {
        if let Some(cb) = &self.withdraw {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(prompt_id, response, by))).ok();
        }
    }

    fn call_short_circuited(&self, prompt: &AskUserQuestionPrompt) {
        if let Some(cb) = &self.on_short_circuited {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(prompt))).ok();
        }
    }

    fn settle_prompt(&self, prompt_id: &str, response: AskUserQuestionResponse, by: AskUserQuestionSettledBy) -> bool {
        let mut withdraw_info: Option<(AskUserQuestionResponse, AskUserQuestionSettledBy)> = None;
        let tx_opt: Option<oneshot::Sender<AskUserQuestionResponse>>;
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(entry) = st.pending.get_mut(prompt_id) else {
                return false;
            };
            if entry.phase == PromptPhase::Settled {
                return false;
            }
            let prior = entry.phase;
            entry.phase = PromptPhase::Settled;
            if let Some(handle) = entry.timer_abort.take() {
                handle.abort();
            }
            tx_opt = entry.tx.take();
            let owner = entry.owner_document_id.clone();
            if prior == PromptPhase::Publishing {
                entry.settled_while_publishing = Some((response.clone(), by));
            } else {
                st.pending.remove(prompt_id);
                if prior == PromptPhase::Published {
                    withdraw_info = Some((response.clone(), by));
                }
            }
            if response.timed_out {
                st.remember_expired(prompt_id.to_owned(), owner);
            }
        }
        if let Some((resp, settled_by)) = withdraw_info {
            self.call_withdraw(prompt_id, &resp, settled_by);
        }
        if let Some(tx) = tx_opt {
            tx.send(response).ok();
        }
        true
    }

    /// Starts a questionnaire request and returns a future resolving to the response.
    pub fn request(
        &self,
        descriptor: QuestionRequestDescriptor,
        owner_document_id: impl Into<String>,
        signal: Option<CancelSignal>,
    ) -> Pin<Box<dyn Future<Output = AskUserQuestionResponse> + Send>> {
        let owner_document_id = owner_document_id.into();
        let now_ms = self.clock.now_ms() as f64;
        let deadline_ms = descriptor.timeout_ms.filter(|ms| ms.is_finite() && *ms > 0.0).map(|ms| now_ms + ms);
        let prompt_id = format!("q-{}", uuid::Uuid::new_v4());
        let prompt = AskUserQuestionPrompt {
            prompt_id: prompt_id.clone(),
            stream_id: descriptor.stream_id,
            tool_call_id: descriptor.tool_call_id,
            questions: descriptor.questions,
            expires_at: deadline_ms.and_then(format_iso_instant),
        };

        if signal.as_ref().is_some_and(CancelSignal::is_cancelled) {
            return Box::pin(std::future::ready(cancelled_response(&prompt_id)));
        }

        let (tx, rx) = oneshot::channel();
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.stopped {
                return Box::pin(std::future::ready(cancelled_response(&prompt_id)));
            }
            if st.detached_streams.contains(&prompt.stream_id) {
                drop(st);
                self.call_short_circuited(&prompt);
                return Box::pin(std::future::ready(cancelled_response(&prompt_id)));
            }
            st.pending.insert(
                prompt_id.clone(),
                PendingEntry {
                    prompt: prompt.clone(),
                    owner_document_id,
                    deadline_ms,
                    phase: PromptPhase::Publishing,
                    settled_while_publishing: None,
                    tx: Some(tx),
                    timer_abort: None,
                },
            );
        }

        // Schedule deadline timer if inside a Tokio runtime.
        if let Some(dl) = deadline_ms
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let wait_ms = (dl - self.clock.now_ms() as f64).max(0.0) as u64;
            let coord = self.clone();
            let pid = prompt_id.clone();
            let jh = handle.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                coord.settle_prompt(&pid, timed_out_response(&pid), AskUserQuestionSettledBy::Host);
            });
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = st.pending.get_mut(&prompt_id) {
                entry.timer_abort = Some(jh.abort_handle());
            } else {
                jh.abort();
            }
        }

        // Listen for abort signal.
        if let Some(sig) = signal.clone()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let coord = self.clone();
            let pid = prompt_id.clone();
            handle.spawn(async move {
                sig.cancelled().await;
                coord.settle_prompt(&pid, cancelled_response(&pid), AskUserQuestionSettledBy::Host);
            });
        }

        // Publish synchronously (may re-entrantly settle the prompt or fail/panic).
        let publish_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.publish)(&prompt)));
        let publish_ok = matches!(publish_result, Ok(Ok(())));

        let settled_during_publish: Option<(AskUserQuestionResponse, AskUserQuestionSettledBy)>;
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = st.pending.get_mut(&prompt_id) {
                settled_during_publish = entry.settled_while_publishing.take();
                if settled_during_publish.is_some() {
                    st.pending.remove(&prompt_id);
                } else if !publish_ok {
                    // Never shown: settle as cancelled without withdrawal.
                    entry.phase = PromptPhase::Admitted;
                } else {
                    entry.phase = PromptPhase::Published;
                }
            } else {
                settled_during_publish = None;
            }
        }

        if let Some((resp, by)) = settled_during_publish {
            self.call_withdraw(&prompt_id, &resp, by);
        } else if !publish_ok {
            self.settle_prompt(&prompt_id, cancelled_response(&prompt_id), AskUserQuestionSettledBy::Host);
        }

        let fallback_id = prompt_id;
        Box::pin(async move { rx.await.unwrap_or_else(|_| cancelled_response(&fallback_id)) })
    }

    /// `respondWithOutcome`.
    pub fn respond_with_outcome(
        &self,
        prompt_id: &str,
        value: &Value,
        owner_document_id: &str,
    ) -> AskUserQuestionRespondOutcome {
        let now_ms = self.clock.now_ms() as f64;
        let check = {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match st.pending.get(prompt_id) {
                None => {
                    if st.expired.get(prompt_id).map(String::as_str) == Some(owner_document_id) {
                        return AskUserQuestionRespondOutcome::Expired;
                    }
                    return AskUserQuestionRespondOutcome::Rejected;
                }
                Some(entry) => {
                    if entry.phase == PromptPhase::Settled || entry.owner_document_id != owner_document_id {
                        return AskUserQuestionRespondOutcome::Rejected;
                    }
                    (entry.deadline_ms, entry.prompt.clone())
                }
            }
        };
        if let Some(dl) = check.0
            && now_ms >= dl
        {
            self.settle_prompt(prompt_id, timed_out_response(prompt_id), AskUserQuestionSettledBy::Host);
            return AskUserQuestionRespondOutcome::Expired;
        }
        let Some(response) = parse_ask_user_question_response(value, &check.1) else {
            return AskUserQuestionRespondOutcome::Rejected;
        };
        if self.settle_prompt(prompt_id, response, AskUserQuestionSettledBy::Owner) {
            AskUserQuestionRespondOutcome::Answered
        } else {
            AskUserQuestionRespondOutcome::Rejected
        }
    }

    /// `respondAsHost`: host-authority answer skipping the owner-document check.
    pub fn respond_as_host(&self, prompt_id: &str, value: &Value) -> AskUserQuestionRespondOutcome {
        let owner = {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.pending.get(prompt_id).map(|e| e.owner_document_id.clone())
        };
        let Some(owner) = owner else {
            return AskUserQuestionRespondOutcome::Rejected;
        };
        self.respond_with_outcome(prompt_id, value, &owner)
    }

    /// `respond`: true when the outcome is not `Rejected`.
    pub fn respond(&self, prompt_id: &str, value: &Value, owner_document_id: &str) -> bool {
        self.respond_with_outcome(prompt_id, value, owner_document_id) != AskUserQuestionRespondOutcome::Rejected
    }

    /// `cancelStream`.
    pub fn cancel_stream(&self, stream_id: &str) {
        let ids: Vec<String> = {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.pending
                .values()
                .filter(|e| e.prompt.stream_id == stream_id)
                .map(|e| e.prompt.prompt_id.clone())
                .collect()
        };
        for pid in ids {
            self.settle_prompt(&pid, cancelled_response(&pid), AskUserQuestionSettledBy::Host);
        }
    }

    /// `detachStream`.
    pub fn detach_stream(&self, stream_id: &str) {
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.detached_streams.insert(stream_id.to_owned());
        }
        self.cancel_stream(stream_id);
    }

    /// `rebindStreamOwner`.
    pub fn rebind_stream_owner(
        &self,
        stream_id: &str,
        from_document_id: &str,
        to_document_id: &str,
    ) -> Vec<AskUserQuestionPrompt> {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.stopped || st.detached_streams.contains(stream_id) {
            return Vec::new();
        }
        let mut rebound = Vec::new();
        for entry in st.pending.values_mut() {
            if entry.prompt.stream_id == stream_id && entry.owner_document_id == from_document_id {
                entry.owner_document_id = to_document_id.to_owned();
                rebound.push(entry.prompt.clone());
            }
        }
        rebound
    }

    /// `releaseStream`.
    pub fn release_stream(&self, stream_id: &str) {
        self.cancel_stream(stream_id);
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.detached_streams.remove(stream_id);
    }

    /// `shutdown`.
    pub fn shutdown(&self) {
        let stream_ids: Vec<String> = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.stopped = true;
            st.pending.values().map(|e| e.prompt.stream_id.clone()).collect()
        };
        for sid in stream_ids {
            self.cancel_stream(&sid);
        }
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.detached_streams.clear();
        st.expired.clear();
        st.expired_order.clear();
    }

    /// `pendingCount`.
    pub fn pending_count(&self) -> usize {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pending.len()
    }

    /// Settles any pending prompts whose deadline is at or before `self.clock.now_ms()`.
    pub fn expire_due_prompts(&self) {
        let now_ms = self.clock.now_ms() as f64;
        let due: Vec<String> = {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.pending
                .values()
                .filter(|e| e.deadline_ms.is_some_and(|dl| now_ms >= dl))
                .map(|e| e.prompt.prompt_id.clone())
                .collect()
        };
        for pid in due {
            self.settle_prompt(&pid, timed_out_response(&pid), AskUserQuestionSettledBy::Host);
        }
    }
}

/// Scope deciding whether `ask_user_question` is declared (`AskUserQuestionExtensionScope`).
#[derive(Debug, Clone, Default)]
pub struct AskUserQuestionExtensionScope {
    /// Usage source (`"chat"`).
    pub usage_source: Option<String>,
    /// Interaction surface (e.g. `"desktop"`, `"telegram"`).
    pub interaction_surface: Option<String>,
    /// Assistant mode.
    pub assistant_mode: bool,
    /// Bot chat.
    pub bot_bound: bool,
    /// Desktop window owner.
    pub renderer_owner: bool,
    /// Paired-device owner.
    pub remote_owner: bool,
    /// Explicitly excluded.
    pub excluded: bool,
}

/// `shouldEnableAskUserQuestionExtension`.
pub fn should_enable_ask_user_question_extension(scope: &AskUserQuestionExtensionScope) -> bool {
    scope.usage_source.as_deref() == Some("chat")
        && scope.interaction_surface.as_deref() != Some("telegram")
        && (scope.renderer_owner || scope.remote_owner)
        && !scope.excluded
        && !scope.assistant_mode
}

/// `resolveAskUserQuestionTimeoutMs`.
pub fn resolve_ask_user_question_timeout_ms(
    requested_seconds: Option<f64>,
    unattended: bool,
    max_seconds: Option<f64>,
) -> Option<f64> {
    let val = requested_seconds.map(Value::from);
    let requested = normalize_ask_user_timeout_seconds(val.as_ref());
    if !unattended {
        return requested.map(|s| s * 1_000.0);
    }
    let longest = max_seconds.unwrap_or(ASK_USER_UNATTENDED_TIMEOUT_SECONDS);
    Some(requested.unwrap_or(longest).min(longest) * 1_000.0)
}

/// `formatAskUserQuestionResponse`.
pub fn format_ask_user_question_response(questions: &[AskUserQuestion], response: &AskUserQuestionResponse) -> String {
    if response.timed_out {
        return "No answer was received before the question expired. Proceed with your best judgement, using any default you stated in the question. Say which assumption you made so the user can correct it. Do not ask the same question again; the user may still send their answer as a follow-up message.".to_owned();
    }
    if response.cancelled {
        return "The user closed the questionnaire without answering. Do not repeat it immediately; continue only if the task can proceed safely, otherwise ask in chat.".to_owned();
    }
    format_ask_user_question_answers(questions, &response.answers)
}

/// Callback invoked by the `ask_user_question` tool to ask the owner.
pub type AskQuestionHandler = Arc<
    dyn Fn(
            String,
            Vec<AskUserQuestion>,
            CancelSignal,
            Option<f64>,
        ) -> Pin<Box<dyn Future<Output = AskUserQuestionResponse> + Send>>
        + Send
        + Sync,
>;

/// JSON Schema for the `questions` argument (`askUserQuestionsSchema`).
pub fn ask_user_questions_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "maxItems": ASK_USER_MAX_QUESTIONS,
        "items": {
            "type": "object",
            "properties": {
                "question": { "type": "string", "minLength": 1, "maxLength": 1000 },
                "header": { "type": "string", "minLength": 1, "maxLength": ASK_USER_MAX_HEADER_LENGTH },
                "options": {
                    "type": "array",
                    "minItems": ASK_USER_MIN_OPTIONS,
                    "maxItems": ASK_USER_MAX_OPTIONS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "label": { "type": "string", "minLength": 1, "maxLength": ASK_USER_MAX_LABEL_LENGTH },
                            "description": { "type": "string", "minLength": 1, "maxLength": ASK_USER_MAX_DESCRIPTION_LENGTH }
                        },
                        "required": ["label", "description"]
                    }
                },
                "multiSelect": { "type": "boolean", "default": false }
            },
            "required": ["question", "header", "options"]
        }
    })
}

struct AskUserQuestionTool {
    request: AskQuestionHandler,
    parameters: Value,
}

#[async_trait]
impl AgentTool for AskUserQuestionTool {
    fn name(&self) -> &str {
        ASK_USER_QUESTION_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Ask User Question"
    }
    fn description(&self) -> &str {
        "Ask the user 1-4 concise structured questions when a material choice cannot be inferred safely. Each question needs 2-5 distinct options with short labels and useful descriptions. The UI automatically offers a custom answer and Skip, so do not add Other or a skip option. If you recommend an option, list it first and end its label with \"(Recommended)\"; the app preselects it so the user can accept it with one key (in a multi-select, mark each option you recommend). The marker counts toward the 60-character label limit. Set timeoutSeconds when the task can reasonably continue without an answer (for example, state a default in the question): after that long you receive a no-answer result and should proceed with your best judgement. Some unattended surfaces always apply a short deadline."
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<ExecutionMode> {
        Some(ExecutionMode::Sequential)
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Never)
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let Some(questions) = arguments.get("questions").and_then(parse_ask_user_questions) else {
            return Err(ToolFailure("The questionnaire is invalid.".to_owned()));
        };
        let timeout_seconds = normalize_ask_user_timeout_seconds(arguments.get("timeoutSeconds"));
        let response =
            (self.request)(tool_call_id.to_owned(), questions.clone(), signal.clone(), timeout_seconds).await;
        let text = format_ask_user_question_response(&questions, &response);
        let details = if signal.is_cancelled() {
            None
        } else {
            build_ask_user_question_recap(&questions, response.cancelled, response.timed_out, &response.answers)
                .map(|r| r.to_value())
        };
        Ok(AgentToolResult {
            content: vec![Content::text(text)],
            details,
            is_error: None,
            structured_content: None,
            terminate: None,
            usage: None,
        })
    }
}

struct AskUserQuestionExtension {
    tool: Arc<dyn AgentTool>,
}

#[async_trait]
impl RuntimeExtension for AskUserQuestionExtension {
    fn id(&self) -> &str {
        ASK_USER_QUESTION_EXTENSION_ID
    }
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        vec![self.tool.clone()]
    }
}

/// `createAskUserQuestionExtension`.
pub fn create_ask_user_question_extension(request: AskQuestionHandler) -> Arc<dyn RuntimeExtension> {
    let parameters = json!({
        "type": "object",
        "properties": {
            "questions": ask_user_questions_schema(),
            "timeoutSeconds": {
                "type": "integer",
                "minimum": ASK_USER_MIN_TIMEOUT_SECONDS,
                "maximum": ASK_USER_MAX_TIMEOUT_SECONDS,
                "description": "Optional. Seconds to wait for an answer before continuing without one."
            }
        },
        "required": ["questions"]
    });
    Arc::new(AskUserQuestionExtension { tool: Arc::new(AskUserQuestionTool { request, parameters }) })
}
