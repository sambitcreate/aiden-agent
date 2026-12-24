//! Desktop per-turn Pi extensions and tool policy (`llm-client.ts` `generationExtensions` +
//! `chatTurnToolRefusal`):
//! - `ask_user_question` (`AskUserQuestionCoordinator` + `create_ask_user_question_extension`)
//! - `rpiv-todo` (`create_todo_extension_runtime` + per-chat `TodoState` + `TodoSnapshotView`)
//! - `advisor` (`AdvisorRuntime` + `AdvisorAttemptStore` under `rust-runs/`)
//! - `display_image` (`create_display_image_extension` + `DisplayImageArtifactStore` staging)
//! - `AGENTS.md` (`AgentsInstructionRefresher` + `AgentsInstructionNotice` observer)
//! - `chatTurnToolRefusal` (`chat_turn_tool_refusal` for the desktop audience)

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use aiden_agent_core::{AgentMessage, CancelSignal};
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort, RuntimeExtension};
use aiden_chat_orchestration::ModelCatalog as _;
use aiden_chat_orchestration::interrupted_wait::{InterruptedWait, interrupted_wait_settled};
use aiden_chat_orchestration::prompt::AgentsInstructionRefresher;
use aiden_chat_orchestration::service::TurnToolRefusalFn;
use aiden_chats::chat_artifacts::{ChatImageArtifact, displayed_assistant_html_usage, displayed_assistant_ui_count};
use aiden_chats::display_image_store::{DisplayImageArtifactStore, DisplayImageAvailability};
use aiden_chats::generative_ui_store::{
    ChatHtmlArtifact, GenerativeUiArtifactStore, GenerativeUiArtifactStoreOptions, RecoveryChat, StageHtmlInput,
};
use aiden_chats::store::ChatStore;
use aiden_composer_core::ask_user_question::{AskUserQuestionPrompt, AskUserQuestionResponse};
use aiden_composer_core::todo::{TodoSnapshotView, TodoTaskView, TodoUnavailableReason, TodoViewStatus};
use aiden_config::PortableConfigStores;
use aiden_core::Clock;
use aiden_extensions::advisor::{
    AdvisorAttemptJournal, AdvisorAttemptStore, AdvisorCandidate, AdvisorExecutor, AdvisorExtensionInput,
    AdvisorGenerationScope, AdvisorModelMetadata, AdvisorProviderInfo, AdvisorResolvedRuntime, AdvisorRuntime,
    AdvisorRuntimeDependencies, AdvisorStreamOptions, advisor_candidates_from_providers,
};
use aiden_extensions::agents_instructions::{
    AGENTS_INSTRUCTION_BYTES, AGENTS_INSTRUCTION_READ_BYTES, AgentsInstructionOptions,
    AgentsInstructionRefresher as ExtAgentsInstructionRefresher,
};
use aiden_extensions::agents_instructions_notice::{
    AgentsInstructionNotice, AgentsInstructionNoticeKind, AgentsInstructionScope,
};
use aiden_extensions::ask_user_question::{
    AskQuestionHandler, AskUserQuestionCoordinator, AskUserQuestionExtensionScope, AskUserQuestionSettledBy,
    QuestionRequestDescriptor, create_ask_user_question_extension, resolve_ask_user_question_timeout_ms,
    should_enable_ask_user_question_extension,
};
use aiden_extensions::chat_turn_tool_policy::{
    ChatToolSurface, ChatTurnAudienceOptions, ChatTurnAudienceParams, chat_turn_audience_for, chat_turn_tool_refusal,
};
use aiden_extensions::display_image::{
    DisplayImageExtensionOptions, DisplayImageExtensionRuntime, DisplayImageExtensionScope, ImageArtifactSource,
    ImageDimensions, ModelOperationsStaging, create_display_image_extension_runtime, displayed_assistant_image_usage,
    plan_model_operations_for_chat, should_enable_image_generation,
};
use aiden_extensions::generative_ui::{
    GenerativeUiExtensionOptions, GenerativeUiExtensionScope, GenerativeUiInlineVisuals, GenerativeUiPreviewOptions,
    PreparedTurnStore, create_generative_ui_extension_runtime_with_preview, prepare_generative_ui_turn_store,
    should_enable_generative_ui_extension,
};
use aiden_extensions::model_image_references::ModelImageReferences;
use aiden_extensions::model_tools::ModelOperationsExtension;
use aiden_extensions::rpiv_todo::{
    TodoAvailability, TodoExtensionScope, TodoSnapshotViewV1, TodoState, TodoStatus,
    TodoUnavailableReason as ExtTodoUnavailableReason, create_todo_extension_runtime, should_enable_todo_extension,
    todo_snapshot_for_renderer,
};
use aiden_genui_core::aiden_ui::ChatUiVisualV1;
use aiden_genui_core::visual_routing::DesignCanvasState;
use aiden_json::{Object, Value};
use aiden_limits::usage_accounting::{
    AccountingProvider, assistant_usage_record, is_local_model_provider, unreported_usage_record,
};
use aiden_limits::usage_store::{UsageRequestStatus, UsageStore};
use aiden_pi_ai::{AssistantMessage, Message, Model, TranscriptContext};
use aiden_shared::provider_failure::provider_error_log_label;
use async_trait::async_trait;

use crate::app::{UiEvent, UiSender};
use crate::turns::Event;
use crate::turns::generation::{PiRuntime, ProviderBook, Sessions};
use crate::turns::model_operations::{self, ImageServices, TurnChat, TurnReferences};
use aiden_extensions::advisor::{ADVISOR_TOOL_NAME, snapshot_advisor_runtime_messages};
use aiden_extensions::rpiv_todo::replay_todo_state_entries;
use aiden_shared::attachment_contract::{MAX_ATTACHMENT_INLINE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE};

/// Whether `name` is a tool that puts an image in the reply (`modelOperationsPlan.imageTools`).
fn offers_images(name: &str) -> bool {
    matches!(name, "display_image" | "generate_image")
}

/// Owner document id for the local desktop window (`ask_user_question`).
pub const DESKTOP_OWNER_DOCUMENT_ID: &str = "desktop";

pub(super) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Converts `aiden_extensions::rpiv_todo::TodoSnapshotViewV1` into the composer's
/// `aiden_composer_core::todo::TodoSnapshotView`.
pub fn to_composer_todo_snapshot(view: &TodoSnapshotViewV1) -> TodoSnapshotView {
    TodoSnapshotView {
        chat_id: view.chat_id.clone(),
        ready: view.availability == TodoAvailability::Ready,
        unavailable_reason: view.unavailable_reason.map(|r| match r {
            ExtTodoUnavailableReason::StorageNotEnabled => TodoUnavailableReason::StorageNotEnabled,
            ExtTodoUnavailableReason::InvalidSnapshot => TodoUnavailableReason::InvalidSnapshot,
        }),
        tasks: view
            .tasks
            .iter()
            .map(|t| TodoTaskView {
                id: t.id,
                subject: t.subject.clone(),
                status: match t.status {
                    TodoStatus::Pending => TodoViewStatus::Pending,
                    TodoStatus::InProgress => TodoViewStatus::InProgress,
                    TodoStatus::Completed => TodoViewStatus::Completed,
                    TodoStatus::Deleted => TodoViewStatus::Deleted,
                },
                active_form: t.active_form.clone(),
                blocked_by: t.blocked_by.clone(),
            })
            .collect(),
    }
}

/// `AskUserQuestionResponseV1` on the wire (for [`AskUserQuestionCoordinator::respond`]).
fn response_value(response: &AskUserQuestionResponse) -> Value {
    let mut o = Object::new();
    o.insert("version", 1.0.into());
    o.insert("promptId", response.prompt_id.as_str().into());
    o.insert("cancelled", response.cancelled.into());
    o.insert("answers", Value::Array(response.answers.iter().map(|answer| answer.to_value()).collect()));
    Value::Object(o)
}

/// Per-turn metadata registered right before a desktop generation starts.
#[derive(Clone)]
struct ActiveTurnMeta {
    stream_id: String,
    executor_provider_id: String,
    executor_model_id: String,
}

/// Desktop [`AdvisorResolvedRuntime`] backed by [`PiRuntime`].
struct DesktopAdvisorResolved {
    provider: AdvisorProviderInfo,
    model: Model,
    runtime: PiRuntime,
}

#[async_trait]
impl AdvisorResolvedRuntime for DesktopAdvisorResolved {
    fn provider(&self) -> &AdvisorProviderInfo {
        &self.provider
    }

    fn model(&self) -> &Model {
        &self.model
    }

    fn api_key(&self) -> Option<&str> {
        None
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
        // A same-model review continuing the executor's request: its whole context (system head
        // and tool declarations included) goes out as is, with the replayed options.
        if let Some(continuation) = options.continuation {
            return self
                .runtime
                .complete_continuation(aiden_agent_runtime::ContinuationRequest {
                    model: self.model.clone(),
                    messages: context.messages,
                    options: continuation,
                    signal,
                })
                .await
                .map_err(|e| e.to_string());
        }
        let mut system_prompt = String::new();
        let mut messages = Vec::new();
        for msg in context.messages {
            match msg {
                Message::System(sys) => {
                    if let aiden_pi_ai::MessageContent::Text(t) = sys.content {
                        if !system_prompt.is_empty() {
                            system_prompt.push('\n');
                        }
                        system_prompt.push_str(&t);
                    }
                }
                other => messages.push(other),
            }
        }
        let req = CompletionRequest {
            model: self.model.clone(),
            system_prompt,
            messages,
            // `streamSimple` without `maxTokens`: the reviewer model's own output cap.
            max_tokens: self.model.max_tokens,
            temperature: None,
            reasoning: options.reasoning,
            signal,
        };
        // `oneOffCallOptions`: a separate review never writes a cache nobody reads.
        let retention =
            (options.cache_retention.as_deref() == Some("none")).then_some(aiden_pi_ai::CacheRetention::None);
        self.runtime.complete_with_identity(req, None, retention).await.map_err(|e| e.to_string())
    }
}

fn provider_to_advisor_info(p: &aiden_provider_prefs::types::Provider) -> AdvisorProviderInfo {
    let model_metadata = p
        .model_metadata
        .as_ref()
        .map(|map| {
            map.iter()
                .map(|(id, meta)| {
                    (
                        id.clone(),
                        AdvisorModelMetadata {
                            name: meta.name.clone(),
                            model_type: meta.model_type.clone(),
                            thinking_levels: meta.thinking_levels.clone().unwrap_or_default(),
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    AdvisorProviderInfo {
        id: p.id.clone(),
        label: p.label.clone(),
        models: p.models.clone(),
        default_model: p.default_model.clone(),
        model_metadata,
        needs_key: p.needs_key,
        has_key: p.has_key,
        is_builtin: p.kind == "pi-builtin",
    }
}

/// Desktop [`AdvisorRuntimeDependencies`] backed by [`ProviderBook`], [`PiRuntime`],
/// [`UsageStore`], and [`AdvisorAttemptStore`].
struct DesktopAdvisorDeps {
    attempts: Arc<dyn AdvisorAttemptJournal>,
    providers: ProviderBook,
    runtime: Arc<Mutex<Option<PiRuntime>>>,
    usage: Arc<UsageStore>,
}

impl DesktopAdvisorDeps {
    fn accounting_provider(&self, info: &AdvisorProviderInfo) -> AccountingProvider {
        if let Some(p) = self.providers.get(&info.id) {
            let label = if aiden_shared::js::trim(&p.label).is_empty() { info.label.clone() } else { p.label };
            AccountingProvider { id: p.id, label, base_url: p.base_url, deployment: p.deployment }
        } else {
            AccountingProvider {
                id: info.id.clone(),
                label: info.label.clone(),
                base_url: String::new(),
                deployment: None,
            }
        }
    }
}

#[async_trait]
impl AdvisorRuntimeDependencies for DesktopAdvisorDeps {
    fn attempts(&self) -> &Arc<dyn AdvisorAttemptJournal> {
        &self.attempts
    }

    async fn list_candidates(&self) -> Result<Vec<AdvisorCandidate>, String> {
        let infos: Vec<AdvisorProviderInfo> = self.providers.all().iter().map(provider_to_advisor_info).collect();
        Ok(advisor_candidates_from_providers(&infos))
    }

    async fn resolve_runtime(
        &self,
        provider_id: &str,
        model_id: &str,
        _signal: CancelSignal,
        _conversation_id: &str,
    ) -> Result<Arc<dyn AdvisorResolvedRuntime>, String> {
        let runtime = lock(&self.runtime).clone().ok_or_else(|| "Model runtime is not available.".to_owned())?;
        let (model, _) = self
            .providers
            .resolve(provider_id, model_id)
            .ok_or_else(|| format!("Model {provider_id}/{model_id} is not available."))?;
        let provider =
            self.providers.all().iter().find(|p| p.id == provider_id).map(provider_to_advisor_info).unwrap_or_else(
                || AdvisorProviderInfo {
                    id: provider_id.to_owned(),
                    label: provider_id.to_owned(),
                    ..AdvisorProviderInfo::default()
                },
            );
        Ok(Arc::new(DesktopAdvisorResolved { provider, model, runtime }))
    }

    async fn record_usage(
        &self,
        message: &AssistantMessage,
        runtime: &dyn AdvisorResolvedRuntime,
        _attempt_id: &str,
    ) -> Result<(), String> {
        let provider = self.accounting_provider(runtime.provider());
        let record = assistant_usage_record(message, &provider, runtime.model(), "advisor");
        self.usage.record(&record)
    }

    async fn record_unreported_usage(
        &self,
        runtime: &dyn AdvisorResolvedRuntime,
        status: &str,
        _attempt_id: &str,
    ) -> Result<(), String> {
        let provider = self.accounting_provider(runtime.provider());
        let local = is_local_model_provider(&provider);
        let req_status = match status {
            "cancelled" => UsageRequestStatus::Cancelled,
            _ => UsageRequestStatus::Failed,
        };
        let model = runtime.model();
        let model_label = (!model.name.is_empty()).then_some(model.name.as_str());
        let record = unreported_usage_record(
            "advisor",
            &provider.id,
            &provider.label,
            &model.id,
            model_label,
            local,
            req_status,
            None,
        );
        self.usage.record(&record)
    }

    fn report_failure(&self, area: &str, error: &str) {
        eprintln!("aiden: advisor {area} failed: {}", provider_error_log_label(error));
    }
}

/// Dependencies needed to build [`DesktopExtensions`].
pub struct DesktopExtensionsDeps {
    pub ui: UiSender,
    pub stores: Arc<PortableConfigStores>,
    pub chats: Arc<ChatStore>,
    pub workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    pub providers: ProviderBook,
    pub pi_runtime: Option<PiRuntime>,
    pub display_image_artifacts: Arc<DisplayImageArtifactStore>,
    pub usage: Arc<UsageStore>,
    pub user_data: PathBuf,
    pub config_dir: PathBuf,
    pub clock: Arc<dyn Clock>,
    /// The chats' journals, read for `rpiv-todo` replay.
    pub sessions: Option<Arc<Sessions>>,
    /// `interruptedWaits`: what a reply is waiting on is saved so a restart can offer it again.
    pub interrupted_waits: Arc<crate::app::InterruptedWaits>,
    /// `hostRunRegistry`: a published question waits there for the Inbox until it settles.
    pub host_runs: Arc<aiden_chat_orchestration::host_runs::HostRunRegistry>,
    /// `createHostRunRecorders`: feeds both the attention registry above and the Remote journal.
    pub run_records: aiden_remote_server::run_records::RunRecorders,
    /// `chatProgressEvents`: a running turn publishes its durable todo here for progress reads.
    pub progress_events: Arc<aiden_remote_host::progress_events::ChatProgressEvents>,
    /// Shared browser service (used on explicit use and for HTML visual snapshots).
    pub browser: Arc<aiden_browser::engine::BrowserService>,
}

/// An image a reply presented while its turn was live, and the tool that presented it.
#[derive(Debug, Clone)]
pub struct PendingImage {
    /// The staged artifact.
    pub artifact: ChatImageArtifact,
    /// `display_image`, `share_image` or `generate_image`.
    pub tool: String,
    /// The provider's raw tool-call id that presented it (`source.toolCallId`); the reply's saved
    /// placement resolves it through the run's timeline.
    pub tool_call_id: String,
}

/// A native (`render_ui`) visual presented during an active turn.
#[derive(Debug, Clone)]
pub struct PendingUiVisual {
    pub visual: ChatUiVisualV1,
    pub tool_call_id: String,
}

/// The visuals a running turn has presented so far ([`DesktopExtensions::live_visuals`]).
#[derive(Debug, Clone, Default)]
pub struct LiveVisuals {
    pub ui: Vec<ChatUiVisualV1>,
    pub html: Vec<aiden_feature_transcript::host::HtmlVisualItem>,
    pub placements: std::collections::BTreeMap<String, String>,
    pub wide: std::collections::BTreeSet<String>,
}

/// An HTML (`render_artifact`) visual presented during an active turn.
#[derive(Debug, Clone)]
pub struct PendingHtmlVisual {
    pub artifact: ChatHtmlArtifact,
    pub html: String,
    pub tool_call_id: String,
    pub layout: String,
}

struct ChatUiDraftState {
    session: aiden_genui_core::ui_draft::UiDraftSession,
    public_ids: HashMap<String, String>,
    drafts: std::collections::BTreeMap<String, ChatUiVisualV1>,
    next_handle: u64,
}

impl ChatUiDraftState {
    fn new() -> Self {
        Self {
            session: aiden_genui_core::ui_draft::UiDraftSession::new(true),
            public_ids: HashMap::new(),
            drafts: std::collections::BTreeMap::new(),
            next_handle: 1,
        }
    }
}

struct DesktopUiDraftHost<'a> {
    public_ids: &'a HashMap<String, String>,
    drafts: &'a mut std::collections::BTreeMap<String, ChatUiVisualV1>,
    changed: &'a mut bool,
    next_handle: &'a mut u64,
}

impl aiden_genui_core::ui_draft::UiDraftHost for DesktopUiDraftHost<'_> {
    fn public_tool_call_id(&self, raw_tool_call_id: &str) -> Option<String> {
        self.public_ids.get(raw_tool_call_id).cloned()
    }

    fn send(&mut self, event: aiden_genui_core::ui_draft::UiDraftEvent) {
        use aiden_genui_core::ui_draft::UiDraftEvent;
        match event {
            UiDraftEvent::UiDraft { tool_call_id, visual } => {
                self.drafts.insert(tool_call_id, *visual);
                *self.changed = true;
            }
            UiDraftEvent::DraftEnd { tool_call_id } => {
                if self.drafts.remove(&tool_call_id).is_some() {
                    *self.changed = true;
                }
            }
        }
    }

    fn schedule(&mut self, _raw_tool_call_id: String, _delay_ms: u64) -> u64 {
        let handle = *self.next_handle;
        *self.next_handle = self.next_handle.wrapping_add(1);
        handle
    }

    fn cancel_scheduled(&mut self, _handle: u64) {}
}

/// Desktop per-turn extensions host (mirroring `aiden-server`'s `ServerExtensions`).
pub struct DesktopExtensions {
    ui: UiSender,
    stores: Arc<PortableConfigStores>,
    chats: Arc<ChatStore>,
    workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    display_image_artifacts: Arc<DisplayImageArtifactStore>,
    generative_ui_artifacts: Arc<GenerativeUiArtifactStore>,
    user_data: PathBuf,
    config_dir: PathBuf,
    clock: Arc<dyn Clock>,
    coordinator: AskUserQuestionCoordinator,
    /// `quitInProgress`: a question withdrawn from now on stays saved for the next launch.
    quitting: Arc<AtomicBool>,
    advisor: Arc<AdvisorRuntime>,
    pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    /// `stream_id` → `chat_id` for routing published questionnaires back to the open chat.
    stream_chats: Mutex<HashMap<String, String>>,
    /// `chat_id` → active turn metadata registered before generation start.
    active_turns: Mutex<HashMap<String, ActiveTurnMeta>>,
    /// `chat_id` → durable in-session `TodoState` for the chat.
    todo_states: Mutex<HashMap<String, TodoState>>,
    /// `chatProgressEvents`: a running turn's durable todo publications reach progress reads.
    progress_events: Arc<aiden_remote_host::progress_events::ChatProgressEvents>,
    /// `chat_id` → images presented during the active turn (drained when persisting the reply).
    pending_images: Arc<Mutex<HashMap<String, Vec<PendingImage>>>>,
    /// `chat_id` → native (`render_ui`) visuals presented during the active turn.
    pending_ui_visuals: Arc<Mutex<HashMap<String, Vec<PendingUiVisual>>>>,
    /// `chat_id` → live streaming `render_ui` draft sessions and current draft visuals (`UiDraftSession`).
    ui_drafts: Arc<Mutex<HashMap<String, ChatUiDraftState>>>,
    /// `chat_id` → HTML (`render_artifact`) visuals presented during the active turn.
    pending_html_visuals: Arc<Mutex<HashMap<String, Vec<PendingHtmlVisual>>>>,
    /// The chats' journals (`rpiv-todo` replays its state from them); `None` in unit tests.
    sessions: Option<Arc<Sessions>>,
    /// Offscreen visual snapshots for phones (`visualSnapshots`, turns/visual_snapshots.rs).
    visual_snapshots: Arc<aiden_genui_core::snapshot_core::VisualSnapshotQueue>,
    /// A paired phone's turns (`aiden serve`'s `RemoteTurnExtensions`): while a phone's turn runs
    /// on a chat, its `ask_user_question` prompts go to the phone and the tool policy is the
    /// remote audience's.
    remote: std::sync::OnceLock<Arc<aiden_remote_server::turn_extensions::RemoteTurnExtensions>>,
    usage: Arc<UsageStore>,
    /// Image generation, once the app has started it.
    images: std::sync::OnceLock<ImageServices>,
    /// The apps connectors show, once the app has opened them.
    mcp_apps: std::sync::OnceLock<Arc<crate::mcp_apps::ConnectorApps>>,
    /// What running turns may send to an image model.
    image_references: TurnReferences,
    /// Asks the user's own llama-server, for the providers opted in to classification.
    classifier: Arc<aiden_providers::local_classifier::LlamaCppClassifier>,
}

/// Keeps the live transcript at each `advisor` call (`snapshotAdvisorRuntimeMessages(
/// candidate.state, toolCallId)`): the loop's messages plus the assistant message that issued
/// the call, taken just before the call runs. TS reads Pi's live agent state, which already
/// holds the results of the calls that finished earlier in the same reply; the Rust loop adds a
/// batch's results to its context only after the batch, so the observer keeps each finished
/// call's result (`afterToolCall`) and appends the issuing reply's ones to the snapshot. It
/// declares nothing, so the prompt is unchanged.
#[derive(Default)]
struct AdvisorLiveTranscript {
    calls: Arc<Mutex<HashMap<String, Vec<AgentMessage>>>>,
    finished: Arc<Mutex<Vec<aiden_agent_core::AgentToolResultMessage>>>,
}

#[async_trait]
impl RuntimeExtension for AdvisorLiveTranscript {
    fn id(&self) -> &str {
        "aiden.advisor-live-transcript"
    }

    async fn before_tool_call(
        &self,
        call: aiden_agent_core::BeforeToolCallContext<'_>,
    ) -> Result<Option<aiden_agent_core::BeforeToolCallResult>, aiden_agent_core::AgentError> {
        if call.tool_call.name == ADVISOR_TOOL_NAME {
            let issued = AgentMessage::Assistant(call.assistant_message.clone());
            let mut snapshot =
                snapshot_advisor_runtime_messages(&call.context.messages, Some(&issued), &call.tool_call.id);
            let issued_ids: Vec<&str> = call
                .assistant_message
                .content
                .iter()
                .filter_map(|block| match block {
                    aiden_pi_ai::Content::ToolCall(tool_call) => Some(tool_call.id.as_str()),
                    _ => None,
                })
                .collect();
            let already = |id: &str| {
                snapshot
                    .iter()
                    .any(|message| matches!(message, AgentMessage::ToolResult(result) if result.tool_call_id == id))
            };
            let earlier: Vec<AgentMessage> = lock(&self.finished)
                .iter()
                .filter(|result| issued_ids.contains(&result.tool_call_id.as_str()) && !already(&result.tool_call_id))
                .cloned()
                .map(AgentMessage::ToolResult)
                .collect();
            snapshot.extend(earlier);
            lock(&self.calls).insert(call.tool_call.id.clone(), snapshot);
        }
        Ok(None)
    }

    async fn after_tool_call(
        &self,
        call: aiden_agent_core::AfterToolCallContext<'_>,
    ) -> Result<Option<aiden_agent_core::AfterToolCallResult>, aiden_agent_core::AgentError> {
        lock(&self.finished).push(aiden_agent_core::AgentToolResultMessage {
            tool_call_id: call.tool_call.id.clone(),
            tool_name: call.tool_call.name.clone(),
            content: call.result.content.clone(),
            details: call.result.details.clone(),
            usage: call.result.usage.clone(),
            is_error: call.is_error,
            duration_ms: None,
            timestamp: 0.0,
        });
        Ok(None)
    }
}

impl DesktopExtensions {
    /// Creates the desktop extensions host with one shared [`AskUserQuestionCoordinator`],
    /// [`AdvisorRuntime`], and per-chat todo state map.
    pub fn new(deps: DesktopExtensionsDeps) -> Arc<Self> {
        let clock_for_attempts = Arc::clone(&deps.clock);
        let attempt_store: Arc<dyn AdvisorAttemptJournal> = Arc::new(AdvisorAttemptStore::new(
            deps.user_data.join("rust-runs"),
            None,
            Some(Arc::new(move || clock_for_attempts.now_ms() as f64)),
        ));
        let pi_runtime = Arc::new(Mutex::new(deps.pi_runtime));
        let advisor_deps: Arc<dyn AdvisorRuntimeDependencies> = Arc::new(DesktopAdvisorDeps {
            attempts: attempt_store,
            providers: deps.providers,
            runtime: Arc::clone(&pi_runtime),
            usage: Arc::clone(&deps.usage),
        });
        let advisor = Arc::new(AdvisorRuntime::new(advisor_deps));
        let usage_for_images = Arc::clone(&deps.usage);
        let waits_for_prompts = Arc::clone(&deps.interrupted_waits);
        let waits_for_settles = Arc::clone(&deps.interrupted_waits);
        let clock_for_prompts = Arc::clone(&deps.clock);
        let records_for_prompts = deps.run_records.clone();
        let records_for_settles = deps.run_records.clone();
        let quitting = Arc::new(AtomicBool::new(false));
        let quitting_for_settles = Arc::clone(&quitting);

        Arc::new_cyclic(|this: &Weak<Self>| {
            let publisher = this.clone();
            let coordinator = AskUserQuestionCoordinator::new(
                Arc::new(move |prompt: &AskUserQuestionPrompt| {
                    let this = publisher.upgrade().ok_or_else(|| "The desktop window closed.".to_owned())?;
                    let chat_id = lock(&this.stream_chats)
                        .get(&prompt.stream_id)
                        .cloned()
                        .ok_or_else(|| "The questionnaire's chat stream is gone.".to_owned())?;
                    this.ui.send(UiEvent::Turns(Event::QuestionAsked {
                        chat_id: chat_id.clone(),
                        prompt: Box::new(prompt.clone()),
                    }));
                    // `rememberInterruptedWait`: a quit or crash offers the question again.
                    waits_for_prompts.remember(
                        &chat_id,
                        InterruptedWait::Question {
                            wait_id: prompt.prompt_id.clone(),
                            asked_at: clock_for_prompts.now_ms() as f64,
                            questions: prompt.questions.clone(),
                        },
                    );
                    // `hostRunRegistry.publish("chat:questionnaire")`: the Inbox's live question.
                    let mut payload = Object::new();
                    payload.insert("promptId", prompt.prompt_id.as_str().into());
                    payload.insert("toolCallId", prompt.tool_call_id.as_str().into());
                    payload.insert(
                        "questions",
                        Value::Array(
                            prompt.questions.iter().map(aiden_chat_orchestration::host_runs::question_value).collect(),
                        ),
                    );
                    if let Some(expires_at) = &prompt.expires_at {
                        payload.insert("expiresAt", expires_at.as_str().into());
                    }
                    records_for_prompts.publish(&prompt.stream_id, "chat:questionnaire", &Value::Object(payload));
                    Ok(())
                }),
                Some(Arc::new(move |prompt_id: &str, response: &AskUserQuestionResponse, by| {
                    // `interruptedWaitSettled`: an answered or expired card is settled; a quit
                    // leaves it saved for the next launch.
                    let quitting = quitting_for_settles.load(Ordering::SeqCst);
                    if interrupted_wait_settled(by == AskUserQuestionSettledBy::Owner, response.timed_out, quitting) {
                        waits_for_settles.forget(prompt_id, None);
                    }
                    let outcome = if response.timed_out {
                        "expired"
                    } else if response.cancelled {
                        "cancelled"
                    } else {
                        "answered"
                    };
                    records_for_settles.question_resolved(prompt_id, outcome);
                })),
                None,
            );
            let genui_root = deps.user_data.clone();
            let generative_ui_artifacts = Arc::new(GenerativeUiArtifactStore::new(GenerativeUiArtifactStoreOptions {
                root: Arc::new(move || genui_root.clone()),
                clock: Arc::clone(&deps.clock),
            }));
            if let Err(error) = generative_ui_artifacts.initialize() {
                eprintln!("aiden: generative UI artifact storage initialization failed: {error}");
            }
            let visual_snapshots = Arc::new(crate::turns::visual_snapshots::queue(
                Arc::clone(&deps.chats),
                Arc::clone(&generative_ui_artifacts),
                Arc::clone(&deps.browser),
            ));
            Self {
                ui: deps.ui,
                stores: deps.stores,
                chats: deps.chats,
                workspaces: deps.workspaces,
                display_image_artifacts: deps.display_image_artifacts,
                generative_ui_artifacts,
                user_data: deps.user_data,
                config_dir: deps.config_dir,
                clock: deps.clock,
                coordinator,
                quitting,
                advisor,
                pi_runtime,
                stream_chats: Mutex::default(),
                active_turns: Mutex::default(),
                todo_states: Mutex::default(),
                progress_events: Arc::clone(&deps.progress_events),
                pending_images: Arc::default(),
                pending_ui_visuals: Arc::default(),
                ui_drafts: Arc::default(),
                pending_html_visuals: Arc::default(),
                sessions: deps.sessions,
                visual_snapshots,
                remote: std::sync::OnceLock::new(),
                usage: usage_for_images,
                images: std::sync::OnceLock::new(),
                mcp_apps: std::sync::OnceLock::new(),
                image_references: TurnReferences::default(),
                classifier: Arc::new(aiden_providers::local_classifier::LlamaCppClassifier::new(Arc::new(
                    aiden_providers::http::UreqFetch,
                ))),
            }
        })
    }

    /// Aiden is quitting: the questions its replies were waiting on are asked again next launch.
    pub fn begin_quit(&self) {
        self.quitting.store(true, Ordering::SeqCst);
    }

    /// Attaches the desktop Remote host's phone-turn extensions (`App::start`).
    pub fn set_remote(&self, remote: Arc<aiden_remote_server::turn_extensions::RemoteTurnExtensions>) {
        self.remote.set(remote).ok();
    }

    /// Attaches image generation once the app has started it.
    pub fn set_images(&self, images: ImageServices) {
        self.images.set(images).ok();
    }

    /// Attaches the apps connectors show in chats.
    pub fn set_mcp_apps(&self, apps: Arc<crate::mcp_apps::ConnectorApps>) {
        self.mcp_apps.set(apps).ok();
    }

    /// A `generate_image` approval names every image the call sends.
    pub fn disclose_image_references(
        &self,
        chat_id: &str,
        args: &Object,
        need: aiden_chat_orchestration::service::ApprovalNeed,
    ) -> aiden_chat_orchestration::service::ApprovalNeed {
        self.image_references.disclose(chat_id, args, need)
    }

    /// The phone-turn extensions when `chat_id`'s current turn was started by a paired phone.
    fn remote_turn(&self, chat_id: &str) -> Option<&Arc<aiden_remote_server::turn_extensions::RemoteTurnExtensions>> {
        self.remote.get().filter(|remote| remote.is_remote_turn(chat_id))
    }

    /// Attaches the live [`PiRuntime`] once [`App::start`](crate::app::App::start) builds it.
    pub fn set_pi_runtime(&self, runtime: PiRuntime) {
        *lock(&self.pi_runtime) = Some(runtime);
    }

    /// Registers a desktop turn before `StartTurn` runs.
    pub fn begin_turn(&self, chat_id: &str, stream_id: &str, provider_id: &str, model_id: &str) {
        lock(&self.stream_chats).insert(stream_id.to_owned(), chat_id.to_owned());
        lock(&self.active_turns).insert(
            chat_id.to_owned(),
            ActiveTurnMeta {
                stream_id: stream_id.to_owned(),
                executor_provider_id: provider_id.to_owned(),
                executor_model_id: model_id.to_owned(),
            },
        );
        lock(&self.pending_images).remove(chat_id);
    }

    /// Returns the active generation `stream_id` for `chat_id`, if any.
    pub fn active_stream_id(&self, chat_id: &str) -> Option<String> {
        lock(&self.active_turns).get(chat_id).map(|meta| meta.stream_id.clone())
    }

    /// Presents an `ask_user_question` prompt directly on behalf of an ACP harness turn
    /// (`classify_antigravity_permission` `interaction_*` requests).
    pub async fn ask_question_direct(
        &self,
        chat_id: &str,
        stream_id: &str,
        tool_call_id: &str,
        questions: Vec<aiden_composer_core::ask_user_question::AskUserQuestion>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> AskUserQuestionResponse {
        lock(&self.stream_chats).insert(stream_id.to_owned(), chat_id.to_owned());
        let timeout_ms = resolve_ask_user_question_timeout_ms(None, false, None);
        let signal = CancelSignal::new();
        let signal_for_cancel = signal.clone();
        tokio::spawn(async move {
            cancel.cancelled().await;
            signal_for_cancel.cancel();
        });
        self.coordinator
            .request(
                QuestionRequestDescriptor {
                    stream_id: stream_id.to_owned(),
                    tool_call_id: tool_call_id.to_owned(),
                    questions,
                    timeout_ms,
                },
                DESKTOP_OWNER_DOCUMENT_ID.to_owned(),
                Some(signal),
            )
            .await
    }

    /// `answerQuestionnaireAsHost`: a paired controller (`runs:control`) answers a window run's
    /// questionnaire with host authority: no owner check, still one-shot.
    pub fn respond_question_as_host(
        &self,
        prompt_id: &str,
        response: &Value,
    ) -> aiden_extensions::ask_user_question::AskUserQuestionRespondOutcome {
        self.coordinator.respond_as_host(prompt_id, response)
    }

    /// Settles a pending questionnaire from the desktop composer (`ComposerHost::answer_question`).
    pub fn respond_question(&self, prompt_id: &str, response: &AskUserQuestionResponse) -> bool {
        self.coordinator.respond(prompt_id, &response_value(response), DESKTOP_OWNER_DOCUMENT_ID)
    }

    /// `remote:getPendingQuestion`: a paired phone's turn's unsettled question on `chat_id`, which
    /// the window shows as well (`chat-pane.tsx` `source: "remote"`).
    pub fn remote_pending_question(&self, chat_id: &str) -> Option<AskUserQuestionPrompt> {
        self.remote.get().and_then(|remote| remote.pending_question_for_chat(chat_id))
    }

    /// `remote:respondQuestionFromHost`: the window answers a phone turn's question with host
    /// authority; `false` when the phone (or an expiry) settled it first.
    pub fn respond_remote_question_from_host(&self, chat_id: &str, response: &AskUserQuestionResponse) -> bool {
        self.remote.get().is_some_and(|remote| {
            remote.respond_question_from_host(chat_id, &response.prompt_id, &response_value(response))
        })
    }

    /// Cancels a pending questionnaire (e.g. when navigating away to Settings so a keep-going
    /// round continues to completion).
    pub fn cancel_question(&self, prompt_id: &str) -> bool {
        let cancelled = AskUserQuestionResponse {
            prompt_id: prompt_id.to_owned(),
            cancelled: true,
            timed_out: false,
            answers: Vec::new(),
        };
        self.respond_question(prompt_id, &cancelled)
    }

    /// Returns the latest composer [`TodoSnapshotView`] for `chat_id`, if any tasks exist.
    pub fn todo_snapshot(&self, chat_id: &str) -> Option<TodoSnapshotView> {
        let state = lock(&self.todo_states).get(chat_id).cloned()?;
        if state.tasks.is_empty() {
            return None;
        }
        Some(to_composer_todo_snapshot(&todo_snapshot_for_renderer(chat_id, &state)))
    }

    /// Drains any images presented via `display_image` during the latest turn for `chat_id`.
    pub fn take_pending_images(&self, chat_id: &str) -> Vec<PendingImage> {
        self.image_references.clear(chat_id);
        lock(&self.pending_images).remove(chat_id).unwrap_or_default()
    }

    /// The running turn's image attachment ids → the public `call-N` id of the call that presented
    /// each (`streamingArtifactPlacements`). A call the timeline has not named yet is left out.
    pub fn live_image_placements(&self, chat_id: &str) -> std::collections::BTreeMap<String, String> {
        let images = lock(&self.pending_images);
        let Some(images) = images.get(chat_id) else { return Default::default() };
        let drafts = lock(&self.ui_drafts);
        let Some(state) = drafts.get(chat_id) else { return Default::default() };
        images
            .iter()
            .filter_map(|image| {
                let call = state.public_ids.get(&image.tool_call_id)?;
                Some((image.artifact.attachment.id.clone(), call.clone()))
            })
            .collect()
    }

    /// Drains any native (`render_ui`) visuals presented during the latest turn for `chat_id`.
    pub fn take_pending_ui_visuals(&self, chat_id: &str) -> Vec<PendingUiVisual> {
        lock(&self.pending_ui_visuals).remove(chat_id).unwrap_or_default()
    }

    /// Drains any HTML (`render_artifact`) visuals presented during the latest turn for `chat_id`.
    pub fn take_pending_html_visuals(&self, chat_id: &str) -> Vec<PendingHtmlVisual> {
        lock(&self.pending_html_visuals).remove(chat_id).unwrap_or_default()
    }

    /// Drives the per-chat [`aiden_genui_core::ui_draft::UiDraftSession`] from streaming tool calls.
    pub fn on_tool_call_stream(&self, chat_id: &str, event: aiden_chat_orchestration::service::ToolCallStreamEvent) {
        use aiden_chat_orchestration::service::ToolCallStreamEvent;
        let mut map = lock(&self.ui_drafts);
        let state = map.entry(chat_id.to_owned()).or_insert_with(ChatUiDraftState::new);
        let mut changed = false;
        match event {
            ToolCallStreamEvent::Delta { raw_tool_call_id, public_tool_call_id, tool_name, args } => {
                if let Some(pid) = public_tool_call_id {
                    state.public_ids.insert(raw_tool_call_id.clone(), pid);
                }
                let mut host = DesktopUiDraftHost {
                    public_ids: &state.public_ids,
                    drafts: &mut state.drafts,
                    changed: &mut changed,
                    next_handle: &mut state.next_handle,
                };
                state.session.delta(&mut host, &raw_tool_call_id, &tool_name, args);
                state.session.flush_call(&mut host, &raw_tool_call_id);
            }
            ToolCallStreamEvent::End { raw_tool_call_id } => {
                let mut host = DesktopUiDraftHost {
                    public_ids: &state.public_ids,
                    drafts: &mut state.drafts,
                    changed: &mut changed,
                    next_handle: &mut state.next_handle,
                };
                state.session.end(&mut host, &raw_tool_call_id);
            }
            ToolCallStreamEvent::Cancel { raw_tool_call_id } => {
                let mut host = DesktopUiDraftHost {
                    public_ids: &state.public_ids,
                    drafts: &mut state.drafts,
                    changed: &mut changed,
                    next_handle: &mut state.next_handle,
                };
                state.session.cancel(&mut host, &raw_tool_call_id);
            }
            ToolCallStreamEvent::Dispose => {
                let mut host = DesktopUiDraftHost {
                    public_ids: &state.public_ids,
                    drafts: &mut state.drafts,
                    changed: &mut changed,
                    next_handle: &mut state.next_handle,
                };
                state.session.dispose(&mut host);
                map.remove(chat_id);
            }
        }
        drop(map);
        if changed {
            self.ui.wake();
        }
    }

    /// The visuals presented so far in `chat_id`'s running turn, for the live transcript
    /// (`streamingUiVisuals`, `streamingVisuals` with their placements and wide layouts).
    pub fn live_visuals(&self, chat_id: &str) -> LiveVisuals {
        let mut live = LiveVisuals::default();
        let mut final_tool_calls: std::collections::HashSet<String> = std::collections::HashSet::new();
        if let Some(items) = lock(&self.pending_ui_visuals).get(chat_id) {
            for item in items {
                live.ui.push(item.visual.clone());
                final_tool_calls.insert(item.tool_call_id.clone());
            }
        }
        if let Some(draft_state) = lock(&self.ui_drafts).get(chat_id) {
            for (tool_call_id, visual) in &draft_state.drafts {
                if !final_tool_calls.contains(tool_call_id) {
                    live.ui.push(visual.clone());
                }
            }
        }
        if let Some(items) = lock(&self.pending_html_visuals).get(chat_id) {
            for item in items {
                live.html.push(aiden_feature_transcript::host::HtmlVisualItem {
                    id: item.artifact.id.clone(),
                    title: item.artifact.title.clone(),
                    media_id: item.artifact.media_id.clone(),
                    size: item.artifact.size as usize,
                });
                live.placements.insert(item.artifact.media_id.clone(), item.tool_call_id.clone());
                if item.layout == "wide" {
                    live.wide.insert(item.artifact.media_id.clone());
                }
            }
        }
        live
    }

    /// Shared HTML generative-UI artifact store (for staging/commit/read).
    pub fn generative_ui_artifacts(&self) -> &Arc<GenerativeUiArtifactStore> {
        &self.generative_ui_artifacts
    }

    /// Queues offscreen snapshots of a saved reply's visuals (`visualSnapshots.enqueue`), in
    /// presentation order: native visuals, then HTML visuals. `message_images` are the reply's own
    /// attachments; each native visual gets the ones it can show (`visualSnapshotImages`).
    pub fn enqueue_visual_snapshots(
        &self,
        chat_id: &str,
        message_id: &str,
        ui_visuals: &[PendingUiVisual],
        html_visuals: &[PendingHtmlVisual],
        message_images: &[aiden_genui_core::snapshot_core::SnapshotAttachment],
    ) {
        use aiden_genui_core::snapshot_core::{SnapshotVisual, VisualSnapshotJob, visual_snapshot_images};
        let mut visuals: Vec<SnapshotVisual> = ui_visuals
            .iter()
            .map(|item| SnapshotVisual::Ui {
                visual_id: item.visual.id.clone(),
                title: item.visual.title.clone(),
                layout: item.visual.layout.clone(),
                visual: item.visual.clone(),
                attachments: visual_snapshot_images(&item.visual, Some(message_images)),
            })
            .collect();
        visuals.extend(html_visuals.iter().map(|item| SnapshotVisual::Html {
            visual_id: item.artifact.media_id.clone(),
            title: item.artifact.title.clone(),
            layout: (item.layout == "wide").then(|| "wide".to_owned()),
        }));
        self.visual_snapshots.enqueue(VisualSnapshotJob {
            chat_id: chat_id.to_owned(),
            message_id: message_id.to_owned(),
            visuals,
        });
    }

    /// Waits until every queued visual snapshot is drawn and stored (tests).
    pub fn visual_snapshots_idle(&self) {
        self.visual_snapshots.idle();
    }

    /// Clears per-chat extension state when a chat is deleted.
    pub fn clear_chat(&self, chat_id: &str) {
        self.visual_snapshots.cancel_chat(chat_id);
        lock(&self.todo_states).remove(chat_id);
        lock(&self.pending_images).remove(chat_id);
        lock(&self.pending_ui_visuals).remove(chat_id);
        lock(&self.pending_html_visuals).remove(chat_id);
        if let Err(error) = self.generative_ui_artifacts.delete_chat(chat_id) {
            eprintln!("aiden: could not delete the chat's generative UI artifacts: {error}");
        }
        self.image_references.clear(chat_id);
        lock(&self.active_turns).remove(chat_id);
        lock(&self.stream_chats).retain(|_, c| c != chat_id);
    }

    /// Resolves `(workspace_id, folder, permission)` for `chat_id`.
    fn workspace_context(&self, chat_id: &str) -> (Option<String>, Option<PathBuf>, String) {
        let bound = lock(&self.workspaces).get(chat_id).cloned();
        let local_doc = self.stores.local.load().ok();
        let workspace_id = bound.as_ref().map(|(id, _)| id.clone()).or_else(|| {
            self.chats
                .get_meta(chat_id)
                .ok()
                .flatten()
                .and_then(|m| m.get("workspaceId").and_then(Value::as_str).map(str::to_owned))
        });
        let ws_record = workspace_id.as_deref().and_then(|id| {
            local_doc
                .as_ref()?
                .get("workspaces")?
                .as_array()?
                .iter()
                .find(|w| w.get("id").and_then(Value::as_str) == Some(id))
                .cloned()
        });
        let permission =
            ws_record.as_ref().and_then(|w| w.get("permission").and_then(Value::as_str)).unwrap_or("ask").to_owned();
        let folder = bound.map(|(_, f)| f).or_else(|| {
            ws_record
                .as_ref()
                .and_then(|w| w.get("folderPath").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        });
        (workspace_id, folder, permission)
    }

    /// Builds the `AGENTS.md` between-steps refresher for `chat_id` and emits any size notices
    /// (`AgentsInstructionNotice`) to the desktop UI thread.
    pub fn agents_instruction_refresher(&self, chat_id: &str) -> Option<AgentsInstructionRefresher> {
        let (_, folder, permission) = self.workspace_context(chat_id);
        let workspace_root = (permission != "none").then_some(folder).flatten();
        let notices = collect_agents_notices(&self.config_dir, workspace_root.as_deref());
        if !notices.is_empty() {
            self.ui.send(UiEvent::Turns(Event::AgentsInstructionNotices { chat_id: chat_id.to_owned(), notices }));
        }
        let clock = Arc::clone(&self.clock);
        AgentsInstructionRefresher::new(
            &self.user_data,
            chat_id,
            &self.config_dir,
            workspace_root.as_deref(),
            Arc::new(move || clock.now_ms() as f64),
        )
        .ok()
    }

    /// Per-turn runtime extensions for `chat_id`, in `llm-client.ts` order (`generationExtensions`
    /// then the advisor), so the declared tool list keeps TS's order:
    /// 1. `ask_user_question`
    /// 2. `display_image` (when the workspace root is bound and accessible)
    /// 3. `rpiv-todo` (state replayed from the chat's journal, `loadDurableTodoSnapshot`)
    /// 4. `advisor` (when allowed and candidates are available)
    ///
    /// A tool-less observer follows the advisor and keeps the transcript each `advisor` call
    /// sees (`snapshotAdvisorRuntimeMessages(candidate.state, toolCallId)`).
    pub fn turn_extensions(
        &self,
        chat_id: &str,
        turn: &aiden_chat_orchestration::service::TurnExtensionContext<'_>,
    ) -> Vec<Arc<dyn RuntimeExtension>> {
        let mut out: Vec<Arc<dyn RuntimeExtension>> = Vec::new();
        let meta = lock(&self.active_turns).get(chat_id).cloned();
        let stream_id = meta.as_ref().map_or_else(|| format!("desktop-{chat_id}"), |m| m.stream_id.clone());
        let (workspace_id, folder, permission) = self.workspace_context(chat_id);
        // NOTE V7-6: nobody watches a scheduled run (`usageSource: "scheduled"`), so it is offered
        // no questions, images or visuals; the Assistant's own automations get no extension tool.
        let scheduled = crate::schedule_runtime::turn_policy(chat_id);
        let assistant_mode = scheduled.as_ref().is_some_and(|policy| policy.mode.is_some());
        let usage_source = if scheduled.is_some() { "scheduled" } else { "chat" };

        // 1. ask_user_question (a phone's turn asks the phone, through its Remote stream)
        let remote = self.remote_turn(chat_id);
        if let Some(remote) = remote {
            out.extend(remote.turn_extensions(chat_id));
        }
        let ask_scope = AskUserQuestionExtensionScope {
            usage_source: Some(usage_source.to_owned()),
            renderer_owner: true,
            remote_owner: false,
            ..AskUserQuestionExtensionScope::default()
        };
        let ask_offered = remote.is_none() && should_enable_ask_user_question_extension(&ask_scope);
        if ask_offered {
            let coordinator = self.coordinator.clone();
            let sid = stream_id.clone();
            let handler: AskQuestionHandler = Arc::new(move |tool_call_id, questions, signal, timeout_seconds| {
                let timeout_ms = resolve_ask_user_question_timeout_ms(timeout_seconds, false, None);
                coordinator.request(
                    QuestionRequestDescriptor { stream_id: sid.clone(), tool_call_id, questions, timeout_ms },
                    DESKTOP_OWNER_DOCUMENT_ID.to_owned(),
                    Some(signal),
                )
            });
            out.push(create_ask_user_question_extension(handler));
        }

        // 2. display_image and the chat's own image operations. Image generation also runs
        // without a folder, where it is the only one of them.
        let is_bot = self.chats.get_meta(chat_id).ok().flatten().is_some_and(|meta| meta.contains_key("botId"));
        let assistant_chat = workspace_id.as_deref() == Some("assistant");
        let image_scope = DisplayImageExtensionScope {
            usage_source: Some(usage_source.to_owned()),
            workspace_root: folder.as_ref().map(|p| p.to_string_lossy().into_owned()),
            permission: permission.clone(),
            assistant_mode: assistant_mode || assistant_chat,
            excluded: is_bot,
            ..DisplayImageExtensionScope::default()
        };
        let model_id = meta.as_ref().map(|m| m.executor_model_id.clone()).unwrap_or_default();
        let image_chat = TurnChat {
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.clone(),
            folder: folder.clone(),
            permission: permission.clone(),
            usage_source,
            remote: remote.is_some(),
            stores: Arc::clone(&self.stores),
            chats: Arc::clone(&self.chats),
        };
        out.extend(self.image_extensions(&image_scope, &image_chat, &stream_id, &model_id));

        // 2b. generative UI (`render_artifact`, `render_ui`, `visualize_guide`, `preview_visual`)
        let images = out.iter().any(|extension| extension.tools().iter().any(|tool| offers_images(tool.name())));
        out.extend(self.visuals_extension(chat_id, &stream_id, &model_id, turn, images));

        // MCP apps render below the MCP tool call that declared one, in this computer's own chats
        // only. The extension adds no tool or prompt, so the cached prefix holds.
        let in_window = !is_bot && !assistant_mode && !assistant_chat && remote.is_none() && usage_source == "chat";
        if in_window && let Some(apps) = self.mcp_apps.get() {
            out.push(apps.turn_extension(chat_id, &stream_id, Arc::clone(turn.public_tool_call_id)));
        }

        // 3. rpiv-todo
        let todo_scope = TodoExtensionScope {
            usage_source: Some(usage_source.to_owned()),
            renderer_owner: true,
            ..TodoExtensionScope::default()
        };
        if should_enable_todo_extension(&todo_scope)
            && let Some(initial) = self.durable_todo_state(chat_id)
        {
            let todo_chat = chat_id.to_owned();
            let todo_stream = stream_id.clone();
            let todo_progress = Arc::clone(&self.progress_events);
            let ui = self.ui.clone();
            let on_durable = Arc::new(move |state: TodoState| {
                let view = to_composer_todo_snapshot(&todo_snapshot_for_renderer(&todo_chat, &state));
                // The durable callback is the only publisher of a running session's task state;
                // an idle paired-device read replays it through `ChatProgressEvents`.
                if let Ok(snapshot) = aiden_json::to_value(&todo_snapshot_for_renderer(&todo_chat, &state)) {
                    todo_progress.durable_todo(&todo_chat, &todo_stream, snapshot);
                }
                ui.send(UiEvent::Turns(Event::TodoUpdated {
                    chat_id: todo_chat.clone(),
                    state: Box::new(state),
                    snapshot: Box::new(view),
                }));
                Box::pin(async {}) as std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
            });
            if let Ok(runtime) = create_todo_extension_runtime(initial, Some(on_durable)) {
                out.push(runtime.extension);
            }
        }

        // 4. advisor (only when an active turn's executor is known and a tokio handle is active)
        if let Some(meta) = meta
            && !meta.executor_provider_id.is_empty()
            && !meta.executor_model_id.is_empty()
        {
            let scope = AdvisorGenerationScope {
                usage_source: Some(usage_source.to_owned()),
                renderer_owner: true,
                ..AdvisorGenerationScope::default()
            };
            // `advisorChooser`: the chooser asks through this window's questionnaires whenever
            // `ask_user_question` is offered to the turn.
            let request_questionnaire = ask_offered.then(|| {
                let coordinator = self.coordinator.clone();
                let sid = stream_id.clone();
                Arc::new(
                    move |tool_call_id: String,
                          questions: Vec<aiden_composer_core::ask_user_question::AskUserQuestion>,
                          signal: CancelSignal| {
                        let coordinator = coordinator.clone();
                        let sid = sid.clone();
                        Box::pin(async move {
                            let timeout_ms = resolve_ask_user_question_timeout_ms(None, false, None);
                            Ok(coordinator
                                .request(
                                    QuestionRequestDescriptor { stream_id: sid, tool_call_id, questions, timeout_ms },
                                    DESKTOP_OWNER_DOCUMENT_ID.to_owned(),
                                    Some(signal),
                                )
                                .await)
                        }) as aiden_extensions::advisor::AdvisorQuestionnaireFuture
                    },
                ) as aiden_extensions::advisor::AdvisorQuestionnaireFn
            });
            // `toolsBeforeAdvisor`: the turn's tools, then each earlier extension's.
            let mut executor_tools: Vec<Arc<dyn aiden_agent_core::AgentTool>> = turn.tools.to_vec();
            for ext in &out {
                for tool in ext.tools() {
                    if !executor_tools.iter().any(|existing| existing.name() == tool.name()) {
                        executor_tools.push(tool);
                    }
                }
            }
            let live = Arc::new(AdvisorLiveTranscript::default());
            let live_calls = Arc::clone(&live.calls);
            let input = AdvisorExtensionInput {
                scope,
                executor: AdvisorExecutor {
                    provider_id: meta.executor_provider_id,
                    model_id: meta.executor_model_id,
                    effort: Some(turn.thinking_level.to_owned()),
                },
                executor_tools,
                // Read twice by a same-model review (its continuation, then the separate review
                // it may fall back to), so the snapshot stays until the turn's extension drops.
                get_live_messages: Arc::new(move |tool_call_id: &str| {
                    lock(&live_calls).get(tool_call_id).cloned().unwrap_or_default()
                }),
                request_questionnaire,
                // Whether this turn can show the chooser follows the device that sent it; the
                // system prompt says so for both cases (`chooserByTurn: true`).
                chooser_by_turn: true,
                // `sideCallPrefix: () => chatSideCallPrefixes.latest(chatId)`.
                side_call_prefix: Some({
                    let chat_id = chat_id.to_owned();
                    Arc::new(move || {
                        let chat_id = chat_id.clone();
                        Box::pin(async move {
                            aiden_agent_runtime::side_call_prefix::chat_side_call_prefixes().latest(&chat_id).await
                        }) as std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>>
                    }) as aiden_extensions::advisor::AdvisorSideCallPrefixFn
                }),
            };
            let advisor = Arc::clone(&self.advisor);
            let ext = if let Ok(handle) = tokio::runtime::Handle::try_current() {
                tokio::task::block_in_place(|| handle.block_on(advisor.extension_for_generation(input)))
            } else {
                None
            };
            if let Some(ext) = ext {
                out.push(ext);
                out.push(live);
            }
        }

        out
    }

    /// `loadDurableTodoSnapshot(chatId, session).snapshot`: the durable todo view an idle progress
    /// read replays, without publishing a turn-start `chat:todo` to the window.
    pub fn progress_todo_snapshot(&self, chat_id: &str) -> Option<aiden_json::Value> {
        let state = self.durable_todo_state_quiet(chat_id)?;
        aiden_json::to_value(&todo_snapshot_for_renderer(chat_id, &state)).ok()
    }

    /// `loadDurableTodoSnapshot`: the chat's todo state replayed from its journal branch (the
    /// newest non-error `todo` result) and published to the composer like TS's turn-start
    /// `chat:todo`. `None` when the journal holds an invalid snapshot (TS then offers no todo
    /// tool).
    fn durable_todo_state(&self, chat_id: &str) -> Option<TodoState> {
        let state = self.durable_todo_state_quiet(chat_id)?;
        let view = to_composer_todo_snapshot(&todo_snapshot_for_renderer(chat_id, &state));
        self.ui.send(UiEvent::Turns(Event::TodoUpdated {
            chat_id: chat_id.to_owned(),
            state: Box::new(state.clone()),
            snapshot: Box::new(view),
        }));
        Some(state)
    }

    fn durable_todo_state_quiet(&self, chat_id: &str) -> Option<TodoState> {
        match self.sessions.as_ref().map(|sessions| sessions.branch_values(chat_id)) {
            Some(Ok(branch)) => replay_todo_state_entries(&branch).ok(),
            // No journal is open (a journalless host): this session's own state.
            _ => Some(lock(&self.todo_states).get(chat_id).cloned().unwrap_or_default()),
        }
    }

    /// `display_image`, then `aiden.model-operations` (`planModelOperationsForChat`).
    fn image_extensions(
        &self,
        scope: &DisplayImageExtensionScope,
        chat: &TurnChat,
        stream_id: &str,
        model_id: &str,
    ) -> Vec<Arc<dyn RuntimeExtension>> {
        let staging = match self.display_image_artifacts.availability() {
            Ok(DisplayImageAvailability::Available) => Ok(()),
            Ok(DisplayImageAvailability::Unavailable(reason)) => Err(reason),
            Err(error) => Err(error.to_string()),
        };
        let images = self.images.get();
        let snapshot =
            images.filter(|_| should_enable_image_generation(scope)).map(ImageServices::snapshot).unwrap_or_default();
        let plan = plan_model_operations_for_chat(scope, snapshot.available, staging.is_ok());
        if let (Err(reason), ModelOperationsStaging::Fail | ModelOperationsStaging::Skip) = (&staging, plan.staging) {
            eprintln!("aiden: images are off for this reply because image staging is unavailable: {reason}");
        }
        if plan.setup_hint && images.is_some() {
            return vec![Arc::new(ModelOperationsExtension::setup_hint())];
        }
        if !plan.image_tools {
            return Vec::new();
        }
        let root = chat.folder.clone().filter(|_| plan.display_image);
        let Some(runtime) = self.display_image_runtime(&chat.chat_id, stream_id, model_id, root) else {
            return Vec::new();
        };
        let mut out: Vec<Arc<dyn RuntimeExtension>> = runtime.extension.iter().cloned().collect();
        if let Some(images) = images {
            let pending = Arc::clone(&self.pending_images);
            let chat_id = chat.chat_id.clone();
            let generated = Arc::new(move || {
                let images = lock(&pending);
                let shown = images.get(&chat_id).map(Vec::as_slice).unwrap_or_default();
                shown.iter().filter_map(|image| model_operations::reference_of(&image.artifact.attachment)).collect()
            });
            let snapshot_images = chat.attachments().unwrap_or_default();
            let references = Arc::new(ModelImageReferences::new(snapshot_images, Arc::new(chat.clone()), generated));
            self.image_references.set(&chat.chat_id, images.handle.clone(), Arc::clone(&references));
            let runtime = Arc::new(runtime);
            let pi = lock(&self.pi_runtime).clone().filter(|_| plan.classify);
            let classifiers = pi.and_then(|pi| {
                let labels = pi.classifier_providers().into_iter().map(|one| (one.id, one.label)).collect();
                Some((model_operations::local_classifiers(&pi, &self.classifier)?, labels))
            });
            out.push(Arc::new(model_operations::extension(
                images,
                chat,
                &snapshot,
                &runtime,
                &references,
                &self.usage,
                classifiers,
            )));
        }
        out
    }

    /// What decides whether this chat's turn may offer visuals (`generativeUiEligible`).
    fn visuals_scope(&self, chat_id: &str) -> GenerativeUiExtensionScope {
        let (workspace_id, folder, permission) = self.workspace_context(chat_id);
        let scheduled = crate::schedule_runtime::turn_policy(chat_id);
        let assistant_run = scheduled.as_ref().is_some_and(|policy| policy.mode.is_some());
        GenerativeUiExtensionScope {
            usage_source: Some(if scheduled.is_some() { "scheduled" } else { "chat" }.to_owned()),
            interaction_surface: Some(
                if self.remote_turn(chat_id).is_some() { "remote" } else { "desktop" }.to_owned(),
            ),
            assistant_mode: assistant_run || workspace_id.as_deref() == Some("assistant"),
            workspace_root: folder.filter(|_| permission != "none"),
            permission,
            excluded: self.chats.get_meta(chat_id).ok().flatten().is_some_and(|meta| meta.contains_key("botId")),
            inline_visuals: crate::turns::visual_snapshots::inline_visuals_mode(&self.stores),
        }
    }

    fn stored_messages(&self, chat_id: &str) -> Vec<Value> {
        let chat = self.chats.get(chat_id).ok().flatten();
        chat.and_then(|chat| chat.get("messages").and_then(Value::as_array).cloned()).unwrap_or_default()
    }

    /// `prepareGenerativeUiTurnStore` for this chat, before a reply that may draw a visual.
    fn prepare_visuals(
        &self,
        chat_id: &str,
        messages: &[Value],
        on_request: bool,
        visualize: bool,
    ) -> Result<PreparedTurnStore, String> {
        let chat = RecoveryChat::of(chat_id, messages);
        prepare_generative_ui_turn_store(self.generative_ui_artifacts.as_ref(), &chat, on_request, visualize)
    }

    /// Why a turn that may draw a visual cannot start: its staging is broken or still holds a
    /// visual that could not be recovered. A plain turn while visuals are "On request" starts.
    pub fn visuals_start_refusal(&self, chat_id: &str, visualize: bool) -> Option<String> {
        let scope = self.visuals_scope(chat_id);
        if !should_enable_generative_ui_extension(&scope) {
            return None;
        }
        let on_request = scope.inline_visuals == Some(GenerativeUiInlineVisuals::OnRequest);
        self.prepare_visuals(chat_id, &self.stored_messages(chat_id), on_request, visualize).err()
    }

    /// The visuals extension (`createGenerativeUiExtensionRuntime`) with this chat's own limits and
    /// the places this turn has tools for.
    fn visuals_extension(
        &self,
        chat_id: &str,
        stream_id: &str,
        model_id: &str,
        turn: &aiden_chat_orchestration::service::TurnExtensionContext<'_>,
        images: bool,
    ) -> Option<Arc<dyn RuntimeExtension>> {
        let scope = self.visuals_scope(chat_id);
        if !should_enable_generative_ui_extension(&scope) {
            return None;
        }
        let on_request = scope.inline_visuals == Some(GenerativeUiInlineVisuals::OnRequest);
        let messages = self.stored_messages(chat_id);
        let prepared = match self.prepare_visuals(chat_id, &messages, on_request, turn.visualize) {
            Ok(prepared) => prepared,
            // The turn was already checked before it started, so the staging broke since.
            Err(reason) => {
                eprintln!("aiden: visuals are off for this reply because their staging broke: {reason}");
                return None;
            }
        };
        if let Some(reason) = &prepared.unavailable_reason {
            let cause = prepared.reconcile_error.as_deref().unwrap_or_default();
            eprintln!(
                "aiden: inline visual staging needs repair; this reply answers without drawing. {reason} {cause}"
            );
        }
        let (stored_bytes, stored_count) = displayed_assistant_html_usage(&messages);
        let offered = |name: &str| turn.tools.iter().any(|tool| tool.name() == name);
        let design_canvas = if offered("canvas_place_frame") {
            DesignCanvasState::On
        } else if offered(aiden_design_canvas::canvas_tools::design_mode_tool::DESIGN_MODE_TOOL_NAME) {
            DesignCanvasState::Offered
        } else {
            DesignCanvasState::Off
        };
        let (pending_ui, pending_html) = (Arc::clone(&self.pending_ui_visuals), Arc::clone(&self.pending_html_visuals));
        let store = Arc::clone(&self.generative_ui_artifacts);
        let (chat_for_ui, chat_for_html, generation) = (chat_id.to_owned(), chat_id.to_owned(), stream_id.to_owned());
        let model = (!model_id.is_empty()).then(|| model_id.to_owned());
        let capture =
            crate::turns::visual_snapshots::preview_capture_fn(Arc::clone(&self.visual_snapshots), chat_id.to_owned());
        let options = GenerativeUiExtensionOptions {
            workspace_root: scope.workspace_root,
            artifact_namespace: format!("{stream_id}:html"),
            existing_chat_html_bytes: stored_bytes + prepared.pending_bytes,
            existing_chat_html_count: stored_count + prepared.pending_count,
            existing_chat_ui_count: displayed_assistant_ui_count(&messages),
            on_request,
            prefer_artifact_this_turn: turn.visualize,
            remote_audience: self.remote_turn(chat_id).is_some(),
            workspace_artifacts: offered("workspace_artifact"),
            design_canvas,
            images,
            on_artifact: Arc::new(move |artifact, html, tool_call_id, layout| {
                store
                    .stage(StageHtmlInput {
                        chat_id: &chat_for_html,
                        generation_id: &generation,
                        model: model.as_deref(),
                        artifact: artifact.clone(),
                        html: &html,
                    })
                    .map_err(|error| error.to_string())?;
                let layout = match layout {
                    aiden_genui_core::placements::HtmlArtifactLayout::Wide => "wide",
                    aiden_genui_core::placements::HtmlArtifactLayout::Column => "column",
                };
                let shown = PendingHtmlVisual { artifact, html, tool_call_id, layout: layout.to_owned() };
                let mut pending = lock(&pending_html);
                let shown_before = pending.entry(chat_for_html.clone()).or_default();
                // Drawing the same visual again replaces it.
                match shown_before.iter_mut().find(|item| item.artifact.media_id == shown.artifact.media_id) {
                    Some(earlier) => *earlier = shown,
                    None => shown_before.push(shown),
                }
                Ok(true)
            }),
            on_ui_visual: Some(Arc::new(move |visual, tool_call_id| {
                let shown = PendingUiVisual { visual, tool_call_id };
                let mut pending = lock(&pending_ui);
                let shown_before = pending.entry(chat_for_ui.clone()).or_default();
                match shown_before.iter_mut().find(|item| item.visual.id == shown.visual.id) {
                    Some(earlier) => *earlier = shown,
                    None => shown_before.push(shown),
                }
                Ok(true)
            })),
        };
        let preview = GenerativeUiPreviewOptions { capture: Some(capture), supports_images: turn.supports_images };
        Some(create_generative_ui_extension_runtime_with_preview(options, preview).extension)
    }

    /// `createDisplayImageExtensionRuntime` with the response's own limits (`onArtifact`): one
    /// image once, at most `MAX_ATTACHMENTS_PER_MESSAGE` images and `MAX_ATTACHMENT_INLINE_BYTES`
    /// per response, staged (with its decoded pixels) before it is presented; a staging failure
    /// fails the tool call.
    fn display_image_runtime(
        &self,
        chat_id: &str,
        stream_id: &str,
        model_id: &str,
        workspace_root: Option<PathBuf>,
    ) -> Option<DisplayImageExtensionRuntime> {
        let existing_messages = self
            .chats
            .get(chat_id)
            .ok()
            .flatten()
            .and_then(|chat| chat.get("messages").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let (existing_bytes, existing_count, existing_pixels) = displayed_assistant_image_usage(&existing_messages);
        let pending = self.display_image_artifacts.usage_by_chat(chat_id).unwrap_or_default();
        let artifacts_store = Arc::clone(&self.display_image_artifacts);
        let pending_images = Arc::clone(&self.pending_images);
        let chat_for_img = chat_id.to_owned();
        let stream_for_img = stream_id.to_owned();
        let model_for_img = (!model_id.is_empty()).then(|| model_id.to_owned());
        let ui_for_img = self.ui.clone();
        let on_artifact =
            Arc::new(move |artifact: ChatImageArtifact, dims: ImageDimensions, source: ImageArtifactSource| {
                let store = Arc::clone(&artifacts_store);
                let pending_images = Arc::clone(&pending_images);
                let chat_id = chat_for_img.clone();
                let stream_id = stream_for_img.clone();
                let model = model_for_img.clone();
                let ui = ui_for_img.clone();
                Box::pin(async move {
                    {
                        let images = lock(&pending_images);
                        let existing = images.get(&chat_id).map(Vec::as_slice).unwrap_or_default();
                        if existing.iter().any(|item| {
                            item.artifact.attachment.id == artifact.attachment.id
                                || item.artifact.attachment.data == artifact.attachment.data
                        }) {
                            return Ok(false);
                        }
                        if existing.len() >= MAX_ATTACHMENTS_PER_MESSAGE {
                            return Err("This response already contains the maximum number of images.".to_owned());
                        }
                        let next_bytes: u64 = existing.iter().map(|item| item.artifact.attachment.size).sum::<u64>()
                            + artifact.attachment.size;
                        if next_bytes > MAX_ATTACHMENT_INLINE_BYTES {
                            return Err("The images shared in this response exceed the 16 MB limit.".to_owned());
                        }
                    }
                    store
                        .stage(&chat_id, &stream_id, model.as_deref(), &artifact, dims.width * dims.height)
                        .map_err(|error| error.to_string())?;
                    lock(&pending_images).entry(chat_id.clone()).or_default().push(PendingImage {
                        artifact: artifact.clone(),
                        tool: source.tool.to_owned(),
                        tool_call_id: source.tool_call_id.clone(),
                    });
                    ui.send(UiEvent::Turns(Event::ImageArtifactPresented { chat_id, artifact: Box::new(artifact) }));
                    Ok(true)
                }) as std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send>>
            });
        create_display_image_extension_runtime(DisplayImageExtensionOptions {
            workspace_root,
            artifact_namespace: Some(stream_id.to_owned()),
            existing_chat_image_bytes: existing_bytes + pending.bytes,
            existing_chat_image_count: existing_count + pending.count,
            existing_chat_image_pixels: existing_pixels + pending.pixels,
            on_artifact,
            before_artifact: None,
        })
        .ok()
    }

    /// Records the latest durable `TodoState` received from `Event::TodoUpdated`.
    pub fn record_todo_state(&self, chat_id: &str, state: TodoState) {
        lock(&self.todo_states).insert(chat_id.to_owned(), state);
    }

    /// `chatTurnToolRefusal` for desktop turns.
    pub fn turn_tool_refusal(&self, chat_id: &str) -> Option<TurnToolRefusalFn> {
        if let Some(remote) = self.remote_turn(chat_id) {
            return remote.turn_tool_refusal(chat_id);
        }
        let surface = ChatToolSurface { usage_source: Some("chat".to_owned()), ..ChatToolSurface::default() };
        let turn = chat_turn_audience_for(
            &ChatTurnAudienceOptions {
                visual_audience: Some("desktop".to_owned()),
                question_prompts_unavailable: false,
                ..ChatTurnAudienceOptions::default()
            },
            &ChatTurnAudienceParams::default(),
        );
        let refusal = chat_turn_tool_refusal(surface, turn);
        Some(Arc::new(move |name: &str| refusal(name, &Value::Null)))
    }
}

/// Inspects `AGENTS.md` at `global_root` and optional `workspace_root` using
/// `aiden_extensions::agents_instructions` and returns any truncation/skip notices.
pub fn collect_agents_notices(global_root: &Path, workspace_root: Option<&Path>) -> Vec<AgentsInstructionNotice> {
    let collected: Arc<Mutex<Vec<AgentsInstructionNotice>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&collected);
    let opts = AgentsInstructionOptions {
        chat_secret: b"desktop-notice-probe".to_vec(),
        global_root: global_root.to_path_buf(),
        workspace_root: workspace_root.map(Path::to_path_buf),
        revalidate: Arc::new(|_| Box::pin(async { Ok(()) })),
        read: None,
        on_notices: Some(Arc::new(move |notices: &[AgentsInstructionNotice]| {
            *lock(&sink) = notices.to_vec();
        })),
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        tokio::task::block_in_place(|| {
            handle.block_on(async move {
                if let Ok(runtime) = ExtAgentsInstructionRefresher::create(opts).await {
                    let ctx = aiden_agent_core::AgentContext { messages: Vec::new(), tools: Vec::new() };
                    drop(runtime.apply(ctx, None).await);
                }
            });
        });
        return lock(&collected).clone();
    }
    // Fallback synchronous size check when called outside a tokio runtime (e.g. unit tests).
    let mut out = Vec::new();
    for (scope, root) in
        [(AgentsInstructionScope::Global, Some(global_root)), (AgentsInstructionScope::Workspace, workspace_root)]
    {
        let Some(root) = root else { continue };
        let file = root.join("AGENTS.md");
        let Ok(meta) = std::fs::symlink_metadata(&file) else { continue };
        if !meta.file_type().is_file() || meta.file_type().is_symlink() {
            continue;
        }
        let size = meta.len();
        if size > AGENTS_INSTRUCTION_READ_BYTES {
            out.push(AgentsInstructionNotice {
                scope,
                kind: AgentsInstructionNoticeKind::Skipped,
                size_bytes: size,
                limit_bytes: AGENTS_INSTRUCTION_READ_BYTES,
                fingerprint: format!("{size:016x}"),
            });
        } else if size > AGENTS_INSTRUCTION_BYTES as u64 {
            out.push(AgentsInstructionNotice {
                scope,
                kind: AgentsInstructionNoticeKind::Truncated,
                size_bytes: size,
                limit_bytes: AGENTS_INSTRUCTION_BYTES as u64,
                fingerprint: format!("{size:016x}"),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_pi_ai::{Content, ToolCall};

    fn tool_call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: Object::new(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        }
    }

    /// `getLiveMessages(toolCallId)`: the advisor reviews the transcript the call was issued
    /// from, including the assistant message that issued it, and nothing for other tools.
    #[tokio::test(flavor = "multi_thread")]
    async fn advisor_calls_see_the_live_transcript_that_issued_them() {
        let observer = AdvisorLiveTranscript::default();
        let history = vec![AgentMessage::user_text("Review the migration plan", 1.0)];
        let mut issued = AssistantMessage::pending(&aiden_agent_core::unknown_model(), 2.0);
        issued.content = vec![Content::ToolCall(tool_call("call-advisor", ADVISOR_TOOL_NAME))];
        let context = aiden_agent_core::AgentContext { messages: history.clone(), tools: Vec::new() };
        for (call, args) in [
            (tool_call("call-read", "read"), Object::new()),
            (tool_call("call-advisor", ADVISOR_TOOL_NAME), Object::new()),
        ] {
            let result = observer
                .before_tool_call(aiden_agent_core::BeforeToolCallContext {
                    assistant_message: &issued,
                    tool_call: &call,
                    args: &args,
                    context: &context,
                })
                .await
                .expect("observer never fails");
            assert_eq!(result, None, "the observer never blocks a call");
        }
        let calls = lock(&observer.calls);
        assert!(!calls.contains_key("call-read"));
        let seen = calls.get("call-advisor").expect("advisor call recorded");
        assert_eq!(seen, &vec![history[0].clone(), AgentMessage::Assistant(issued.clone())]);
        drop(calls);
        assert!(observer.tools().is_empty() && observer.system_prompt().is_none(), "declares nothing");
    }

    /// An advisor call after a call that finished earlier in the same reply sees that call's
    /// result, as TS's live agent state does (the Rust loop adds a batch's results after it).
    #[tokio::test(flavor = "multi_thread")]
    async fn advisor_calls_see_earlier_results_from_the_same_reply() {
        let observer = AdvisorLiveTranscript::default();
        let history = vec![AgentMessage::user_text("Review the migration plan", 1.0)];
        let mut issued = AssistantMessage::pending(&aiden_agent_core::unknown_model(), 2.0);
        let read = tool_call("call-read", "read");
        let advisor = tool_call("call-advisor", ADVISOR_TOOL_NAME);
        issued.content = vec![Content::ToolCall(read.clone()), Content::ToolCall(advisor.clone())];
        let context = aiden_agent_core::AgentContext { messages: history.clone(), tools: Vec::new() };
        let args = Object::new();
        // An unrelated earlier reply's result is not this reply's.
        let stale = tool_call("call-other", "read");
        let output = aiden_agent_core::AgentToolResult::text("plan.md: step 1");
        for finished in [&stale, &read] {
            observer
                .after_tool_call(aiden_agent_core::AfterToolCallContext {
                    assistant_message: &issued,
                    tool_call: finished,
                    args: &args,
                    result: &output,
                    is_error: false,
                    context: &context,
                })
                .await
                .expect("observer never fails");
        }
        observer
            .before_tool_call(aiden_agent_core::BeforeToolCallContext {
                assistant_message: &issued,
                tool_call: &advisor,
                args: &args,
                context: &context,
            })
            .await
            .expect("observer never fails");
        let calls = lock(&observer.calls);
        let seen = calls.get("call-advisor").expect("advisor call recorded");
        assert_eq!(seen.len(), 3, "history, the issuing reply, and the read result");
        assert_eq!(seen[1], AgentMessage::Assistant(issued.clone()));
        match &seen[2] {
            AgentMessage::ToolResult(result) => {
                assert_eq!(result.tool_call_id, "call-read");
                assert_eq!(result.content, output.content);
            }
            other => panic!("expected the read result, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn desktop_advisor_deps_records_completed_and_unreported_usage() {
        let dir = tempfile::TempDir::new().unwrap();
        let clock: Arc<dyn Clock> = Arc::new(aiden_core::FakeClock::new(1_700_000_000_000));
        let ids: Arc<dyn aiden_core::IdSource> = Arc::new(aiden_core::SequentialIds::new(1, 1));
        let user_data = dir.path().join("userData");
        let config_dir = dir.path().join("aiden");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&user_data).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let stores = Arc::new(PortableConfigStores::new(
            aiden_config::ConfigRoots { portable: config_dir, user_data: user_data.clone(), home },
            aiden_config::StoreHooks {
                clock: Some(clock.clone()),
                ids: Some(ids.clone()),
                ..aiden_config::StoreHooks::default()
            },
        ));
        let limits = crate::turns::limits::Limits::open(&user_data, stores, clock.clone(), ids);
        let attempt_store: Arc<dyn AdvisorAttemptJournal> =
            Arc::new(AdvisorAttemptStore::new(user_data.join("rust-runs"), None, None));
        let deps = DesktopAdvisorDeps {
            attempts: attempt_store,
            providers: ProviderBook::default(),
            runtime: Arc::new(Mutex::new(None)),
            usage: Arc::clone(&limits.usage),
        };
        struct DummyResolved {
            provider: AdvisorProviderInfo,
            model: Model,
        }
        #[async_trait]
        impl AdvisorResolvedRuntime for DummyResolved {
            fn provider(&self) -> &AdvisorProviderInfo {
                &self.provider
            }
            fn model(&self) -> &Model {
                &self.model
            }
            fn api_key(&self) -> Option<&str> {
                None
            }
            fn headers(&self) -> Option<&BTreeMap<String, String>> {
                None
            }
            async fn consult(
                &self,
                _context: TranscriptContext,
                _options: AdvisorStreamOptions,
                _signal: CancelSignal,
            ) -> Result<AssistantMessage, String> {
                unreachable!()
            }
        }
        let mut model = aiden_agent_core::unknown_model();
        model.id = "reviewer-1".to_owned();
        model.name = "Reviewer One".to_owned();
        let resolved = DummyResolved {
            provider: AdvisorProviderInfo {
                id: "openai".to_owned(),
                label: "OpenAI".to_owned(),
                ..AdvisorProviderInfo::default()
            },
            model: model.clone(),
        };
        let mut msg = AssistantMessage::pending(&model, 1_700_000_001_000.0);
        msg.stop_reason = aiden_pi_ai::StopReason::Stop;
        msg.usage.input = 100.0;
        msg.usage.output = 40.0;
        msg.usage.total_tokens = 140.0;
        msg.usage.cost.total = 0.025;

        deps.record_usage(&msg, &resolved, "attempt-1").await.expect("record completed advisor usage");
        deps.record_unreported_usage(&resolved, "failed", "attempt-2").await.expect("record failed advisor usage");
        deps.record_unreported_usage(&resolved, "cancelled", "attempt-3")
            .await
            .expect("record cancelled advisor usage");

        let raw = std::fs::read_to_string(user_data.join("usage.json")).expect("read usage.json");
        let doc = aiden_json::parse(&raw).expect("parse usage.json");
        let buckets = doc.get("buckets").and_then(Value::as_array).expect("buckets");
        let advisor_buckets: Vec<&Value> =
            buckets.iter().filter(|b| b.get("source").and_then(Value::as_str) == Some("advisor")).collect();
        assert!(!advisor_buckets.is_empty(), "expected advisor buckets in usage.json");
        let total_requests: f64 =
            advisor_buckets.iter().filter_map(|b| b.get("requests").and_then(Value::as_f64)).sum();
        assert_eq!(total_requests, 3.0);
        let failed: f64 = advisor_buckets.iter().filter_map(|b| b.get("failedRequests").and_then(Value::as_f64)).sum();
        let cancelled: f64 =
            advisor_buckets.iter().filter_map(|b| b.get("cancelledRequests").and_then(Value::as_f64)).sum();
        assert_eq!(failed, 1.0);
        assert_eq!(cancelled, 1.0);
    }
}
