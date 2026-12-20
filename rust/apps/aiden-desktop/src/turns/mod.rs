//! The turn half of the desktop: every chat's live reply, its queue and busy mode, and the turn
//! methods that save messages, start and settle replies, and route generation events.
//!
//! [`TurnsState`] holds the turn data; the methods stay on [`App`] because starting, stopping and
//! finishing a turn read and rebuild the rest of the app (the route, the transcript, the
//! provider selection and the services). `app::UiEvent::Turns` carries their background events.

pub mod acp;
pub mod btw;
pub mod context_lifecycle;
pub mod extensions;
pub mod first_message;
pub mod fork;
pub mod fork_summary;
pub mod generation;
// NOTE S-final2: the keep-going loop (`goal-main.ts`) on the desktop.
pub mod goal_engine;
pub mod goals;
pub mod interrupted;
pub mod limits;
pub mod model_load;
pub mod model_operations;
pub mod queue;
pub mod recovery;
pub mod skills;
pub mod titles;
pub mod tools;
pub mod visual_snapshots;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use aiden_agent_core::CancelSignal;
use aiden_chat_orchestration::context_lifecycle::{
    CompactChatClosed, CompactChatClosedReason, ContextLifecycleAudience,
};
use aiden_chat_orchestration::generation::initialization_terminal::{
    GenerationInitializationTerminalState, InitializationTerminalChatStore, InitializationTerminalStatus,
    PersistInitializationTerminalOptions, chat_store_initialization_terminal_append,
    persist_generation_initialization_terminal,
};
use aiden_chat_orchestration::generation::start::{
    ChatGenerationStartDependencies, ChatGenerationStartParams, ChatTitleStartInput, desktop_chat_execution_options,
    start_generation_and_maybe_title,
};
use aiden_chat_orchestration::pending_attention::{
    ChatPendingAttention, ChatPendingAttentionSources, GoalNeedsYou, InterruptedRunWaits, LiveRunAttention,
    PendingAttentionRecorder, dismiss_detached_attention, live_run_attention, parse_pending_attention_ids,
    pending_attention_for_chats, read_interrupted_run_waits,
};
use aiden_chat_orchestration::renderer_mutations::{
    ArtifactRecoveryMessage, ChatGenerating, RendererChatMutationDeps, RendererChatMutations, RendererChatStore,
    UnresolvedArtifactMessage, WorkspaceExists,
};
use aiden_chat_orchestration::{
    ChatRunInputAdmissionRequest, ChatRunInputAdmissionResult, ChatRunInputMode, ChatTurnAdmission, ChatTurnLease,
    OwedTurnContext, OwedTurnHost, OwedTurnPlan, RunInputAdmissionError, RunInputRejectionReason,
    owed_turn_start_request,
};
use aiden_chats::{AppendMeta, NewChat};
use aiden_compaction::CompactionEvent;
use aiden_composer_core::queue::CompactionHoldOutcome;
use aiden_composer_core::submission::BusySendMode;
use aiden_feature_approvals::{ApprovalReply, ApprovalsState, Decision, PendingApproval};
use aiden_feature_composer::WorkspaceEntry;
use aiden_generation_core::compaction::CompactionEngine;
pub use aiden_generation_core::contracts::RunInputMode;
use aiden_generation_core::contracts::{
    AgentCommand, AgentCommandError, ApprovalDecision, CancelOrigin, GenerationEvent, GenerationEventBody, LimitNotice,
    StartReceipt, StartTurnParams, StatusPhase, ToolPhase,
};
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::{JsString, Object, Value};
use aiden_protocol::{Attachment, ChatMessage, GenerationCancellationOrigin, GenerationTimeline};
use aiden_transcript_core::activity::{ToolActivity, ToolActivityState};
use aiden_transcript_core::live_reply::{
    LiveReplyStream, StreamChannel, StreamEvent, StreamHandlers, StreamPayloadParser, StreamScope,
};

use crate::app::{App, CHOOSE_MODEL, ToastKind, owner};

/// The reply that is streaming now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveTurn {
    pub chat_id: String,
    pub stream_id: Option<String>,
    pub text: String,
    pub reasoning: String,
    pub provider_id: String,
    pub model: String,
    /// The run sent something back (before that it is starting).
    pub received: bool,
    /// A local model is loading (`chat:status` `model_loading`).
    pub model_loading: bool,
    /// The failed request about to be sent again (`chat:status` `retrying`).
    pub retry: Option<aiden_transcript_core::model_call_retry::ModelCallRetryView>,
    /// Live tool-step / reasoning / compaction timeline from `LiveReplyStream`.
    pub live_timeline: Option<GenerationTimeline>,
    /// Current live tool activity phase for `resolveAgentActivity`.
    pub tool_activity: Option<ToolActivity>,
    /// Stop was pressed and is settling.
    pub stopping: bool,
    /// When the last non-empty text delta arrived (`markTextStreaming`).
    pub last_text_delta_at: Option<f64>,
    /// Active provider usage-limit wait (`Waiting for <provider>’s usage limit · next try ...`).
    pub usage_limit_wait: Option<aiden_generation_core::contracts::UsageLimitWaitView>,
    /// Images presented via `display_image` during this live turn (`displayedImages`).
    pub displayed_images: Vec<Attachment>,
    /// When the live turn started (ms since epoch), for Inbox Working row duration.
    pub started_at: f64,
    /// `dispatchSpendingRefusal` (llm-client.ts): the spending refusal a usage-limit retry met at
    /// dispatch. A provider failure that follows reports this refusal instead, with no
    /// `providerFailure` attached (`decideGenerationTerminal`).
    pub dispatch_spending_refusal: Option<String>,
}

/// `TEXT_STREAMING_IDLE_MS` (chat-pane.tsx): prose counts as still streaming this long after its
/// last delta, so earlier prose does not pin the live edge to "Responding…" while the model
/// reasons or writes tool arguments.
pub const TEXT_STREAMING_IDLE_MS: f64 = 2_000.0;

impl LiveTurn {
    /// Takes the run's live timeline; its latest pending, waiting or running tool step is the
    /// live tool activity (chat-pane.tsx: `latestActiveAgentStep(displayedGenerationTimeline)`),
    /// so a call still "Preparing" its arguments already owns the activity line.
    pub fn set_live_timeline(&mut self, timeline: GenerationTimeline) {
        self.tool_activity =
            aiden_transcript_core::timeline::latest_active_agent_step(Some(&timeline)).map(|step| ToolActivity {
                state: ToolActivityState::Running,
                label: step.label.to_string(),
                tool_name: step.tool_name.clone(),
            });
        self.live_timeline = Some(timeline);
    }

    /// `textStreaming`: a text delta arrived within [`TEXT_STREAMING_IDLE_MS`] of `now`.
    pub fn text_streaming(&self, now: f64) -> bool {
        recovery::detached_text_streaming_remaining(self.last_text_delta_at, now, TEXT_STREAMING_IDLE_MS) > 0.0
    }
}

/// Re-syncs when a live reply's text-streaming window closed since the last frame, and wakes the
/// window when one is still open. Returns whether the view changed.
pub fn tick_text_streaming(s: &mut App, tx: &mut rune::Tx) -> bool {
    // Once the background generation service exists, ordinary Telegram chats run on it.
    if s.services.background.is_some() && !s.services.bots.telegram.has_chat_engine() {
        crate::bots::telegram::connect_desktop_chat_engine(s);
    }
    let now = s.now() as f64;
    let mut changed = false;
    for live in s.turns.live.values_mut() {
        let Some(at) = live.last_text_delta_at else { continue };
        let remaining = at + TEXT_STREAMING_IDLE_MS - now;
        if remaining <= 0.0 {
            live.last_text_delta_at = None;
            changed = true;
        } else {
            tx.wake_after(std::time::Duration::from_millis(remaining.ceil() as u64));
        }
    }
    if changed {
        s.sync();
    }
    changed
}

/// What background turn work hands the UI thread.
#[derive(Debug)]
pub enum Event {
    /// A generation event.
    Generation(Box<GenerationEvent>),
    /// A `StartTurn` reply.
    Started { chat_id: String, stream_id: String, result: Result<StartReceipt, AgentCommandError> },
    /// An `Approve` reply.
    Approved { approval_id: String, settled: bool },
    /// An owed next turn ready to start on the UI thread after run settlement.
    StartOwed(Box<OwedTurnPlan<OwedTurnContext, GenerationCancellationOrigin>>),
    /// Live `compact_context` step snapshot emitted during manual compaction.
    CompactionTimeline { chat_id: String, timeline: GenerationTimeline },
    /// Settled manual compaction outcome (releases the queue hold on success or pauses on fail).
    Compacted { chat_id: String, timeline: Option<Value>, model: String, result: Result<bool, String> },
    /// NOTE S-final2: the keep-going loop's work for the UI thread (`goal-main.ts`).
    Goal(crate::turns::goal_engine::GoalEvent),
    /// A `/until` goal check started or ended.
    GoalChecksChanged,
    /// The `ask_user_question` extension published a structured questionnaire for the chat.
    QuestionAsked { chat_id: String, prompt: Box<aiden_composer_core::ask_user_question::AskUserQuestionPrompt> },
    /// `remote:approval-changed`: a paired phone's turn published or settled `prompt_id` on the
    /// chat; the window re-reads the chat's pending phone question.
    RemoteQuestionChanged { chat_id: String, prompt_id: String },
    /// The `rpiv-todo` extension committed a durable todo snapshot for the chat.
    TodoUpdated {
        chat_id: String,
        state: Box<aiden_extensions::rpiv_todo::TodoState>,
        snapshot: Box<aiden_composer_core::todo::TodoSnapshotView>,
    },
    /// The `display_image` extension staged an image artifact for the chat.
    ImageArtifactPresented { chat_id: String, artifact: Box<aiden_chats::chat_artifacts::ChatImageArtifact> },
    /// `AGENTS.md` size/skip notices collected when preparing a turn.
    AgentsInstructionNotices {
        chat_id: String,
        notices: Vec<aiden_extensions::agents_instructions_notice::AgentsInstructionNotice>,
    },
    /// A live `/btw` side-question event (`chats:btw-event`).
    BtwEvent(Box<aiden_extensions::btw_shared::BtwEventV1>),
    /// An async `/btw` start call settled with a receipt or refusal.
    BtwStartSettled {
        chat_id: String,
        token: u64,
        result: Result<aiden_extensions::btw_shared::BtwStartReceiptV1, String>,
    },
    /// Provider returned 429; request is waiting on the usage-limit gate.
    UsageLimitWaiting { chat_id: String, wait: aiden_generation_core::contracts::UsageLimitWaitView },
    /// Provider usage-limit wait ended (retry started, content arrived, or aborted).
    UsageLimitCleared { chat_id: String },
    /// Re-checking spending after a usage-limit wait refused the retry.
    UsageLimitSpendingRefused { chat_id: String, spending: aiden_generation_core::contracts::SpendingStatusView },
}

/// Bridges `GenerationService`'s [`OwedTurnHost`] onto the UI thread (`Event::StartOwed`).
pub struct DesktopOwedTurnHost {
    pub ui: crate::app::UiSender,
    pub deleting_chats: std::sync::Arc<aiden_chats::deletion::ChatDeletionGate>,
}

impl OwedTurnHost<OwedTurnContext, GenerationCancellationOrigin> for DesktopOwedTurnHost {
    fn refuses(&self, chat_id: &str) -> bool {
        self.deleting_chats.is_deleting(chat_id)
    }

    fn start(&self, plan: OwedTurnPlan<OwedTurnContext, GenerationCancellationOrigin>) -> Result<(), String> {
        if self.ui.try_send(crate::app::UiEvent::Turns(Event::StartOwed(Box::new(plan)))) {
            Ok(())
        } else {
            Err("The UI event loop is no longer running.".to_owned())
        }
    }
}

/// `sessionCommand`'s copy for a compaction that saved nothing, with the failure's own text.
fn closed_compaction_copy(closed: &CompactChatClosed) -> String {
    let copy = match closed.reason {
        CompactChatClosedReason::AlreadyCompact => "This chat is already compact enough.",
        CompactChatClosedReason::Busy => "Finish the current response or approval first.",
        CompactChatClosedReason::Archived => "This chat is archived or unavailable.",
        CompactChatClosedReason::NotCanonical => "This legacy Bot conversation is read-only.",
        CompactChatClosedReason::ProviderUnavailable => "The saved provider is unavailable.",
        CompactChatClosedReason::ContextMetadataInvalid => "The saved model context is invalid.",
        CompactChatClosedReason::Cancelled => "Compaction was cancelled.",
        CompactChatClosedReason::CompactionFailed => {
            return closed.detail.clone().unwrap_or_else(|| "Compaction failed.".to_owned());
        }
    };
    copy.to_owned()
}

/// One manual compaction the person started.
#[derive(Debug, Clone)]
pub struct ManualCompactionRun {
    /// The engine the command named; `None` uses Settings.
    pub engine: Option<CompactionEngine>,
    pub cancel: CancelSignal,
}

/// The live replies, queues, busy mode and turn errors of every chat.
#[derive(Default)]
pub struct TurnsState {
    /// NOTE O-browser5a: grabbed browser elements (`GrabbedElementContextV1` values) the next
    /// person turn saves on its user message (`options.grabbedElements`); taken once by
    /// `start_turn_inner`.
    pub next_grabbed_elements: Vec<Value>,
    /// Optional `inputSource` (e.g. `"voice"` for Aiden Live) for the next person send/steer;
    /// taken once by `start_turn_inner`, `run_input`, or `queue_draft`.
    pub next_input_source: Option<String>,
    /// The replies streaming now, by chat: each chat generates on its own, as in Electron.
    pub live: BTreeMap<String, LiveTurn>,
    /// Renderer-side `LiveReplyStream` folds keyed by `stream_id`.
    pub live_streams: HashMap<String, LiveReplyStream>,
    /// The running legacy chat streams registered on the shared `LegacyChatWorkHost` (keyed by
    /// `stream_id`), settled when the turn ends so a Bot pause can stop ordinary chat work.
    pub legacy_chat_streams: HashMap<String, aiden_bot_runtime::bot_pause_steps::LegacyChatStream>,
    /// In-flight manual compactions by chat, holding their live `compact_context` timeline.
    pub manual_compacting: BTreeMap<String, Option<GenerationTimeline>>,
    /// The runs behind [`Self::manual_compacting`], for the status line and its Cancel.
    pub compaction_runs: BTreeMap<String, ManualCompactionRun>,
    /// "Send behavior while busy" chosen in the busy send button's menu (this session).
    pub busy_mode: BusySendMode,
    /// Each chat's last turn error, shown under its transcript until it sends again.
    pub turn_errors: HashMap<String, String>,
    /// Chats with an unpersisted image response in this session (`hasUnpersistedResponse`).
    pub unpersisted_image_chats: BTreeSet<String>,
    /// App-wide append reconciliation required until reload (`useAppendReconciliationRequired`).
    pub append_reconciliation_required: bool,
    /// Per-chat append reconciliation set (never cleared on chat switch).
    pub append_reconciliation_chats: BTreeSet<String>,
    /// Whether the persistent infinite-duration reconciliation toast has been shown.
    pub append_reconciliation_toast_shown: bool,
    /// Active `ask_user_question` prompt per chat, displayed in the composer card.
    pub pending_questions: HashMap<String, aiden_composer_core::ask_user_question::AskUserQuestionPrompt>,
    /// Active recovered-question wait id per chat (`chats:interruptedWaits`).
    pub recovered_question_waits: HashMap<String, String>,
    /// Chats whose recovered-question answer is currently being appended/sent (per-chat so other
    /// chats' questions stay usable).
    pub recovered_answer_sending: BTreeSet<String>,
    /// Test seam: chats whose recovered-question answer stays in flight until settled.
    pub hold_recovered_answer_chats: BTreeSet<String>,
    /// Generation owner for each pending approval (so the desktop can answer paired-phone approvals
    /// and distinguish local vs remote-origin approvals when leaving a chat).
    pub approval_owners: HashMap<String, aiden_generation_core::contracts::GenerationOwner>,
    /// NOTE V7-6: allows per workspace and tool since Aiden opened (`renderer/lib/switch-to-auto.ts`).
    pub workspace_allows: aiden_feature_approvals::repeat_nudge::WorkspaceAllows,
    /// When each chat's current pending approval began (ms), for Inbox Needs you wait timers.
    pub approval_since: HashMap<String, f64>,
    /// When each chat's current pending question began (ms), for Inbox Needs you wait timers.
    pub question_since: HashMap<String, f64>,
    /// Latest durable `rpiv-todo` snapshot per chat, displayed in the composer todo panel.
    pub todos: HashMap<String, aiden_composer_core::todo::TodoSnapshotView>,
    /// Per-chat `/btw` side-question card state and follow-up drafts.
    pub btw: btw::BtwState,
    /// Per-session deduplication log for `AGENTS.md` truncation/skip notices.
    pub agents_notices: aiden_extensions::agents_instructions_notice::AgentsInstructionNoticeLog,
    /// Test-only pause and fault-injection seams for async IPC race tests.
    pub test_seams: recovery::TurnTestSeams,
}

/// The desktop's payload contracts for a [`LiveReplyStream`].
pub struct DesktopStreamParser;

/// The renderer-side `LiveReplyStream` of `stream_id` (`useGenerationStream`), subscribed on its
/// first event: it folds the generation's timeline and its helpers' live conversations
/// (`chat:subagent-transcript` into `projection.subagentTranscripts`).
pub(crate) fn live_reply_stream<'a>(
    streams: &'a mut HashMap<String, LiveReplyStream>,
    stream_id: &str,
    chat_id: &str,
    clock: &dyn aiden_core::Clock,
) -> &'a mut LiveReplyStream {
    streams.entry(stream_id.to_owned()).or_insert_with(|| {
        let (stream, _) = LiveReplyStream::subscribe(
            stream_id.to_owned(),
            StreamScope { chat_id: chat_id.to_owned(), workspace_id: None },
            StreamHandlers { subagent_transcript: true, ..StreamHandlers::default() },
            None,
            &[],
            &DesktopStreamParser,
            clock,
        );
        stream
    })
}

/// `chat:subagent-transcript` into the live stream of `chat_id`'s running generation; the
/// stream's folded helper transcripts, or `None` when the chat runs no generation now.
pub(crate) fn fold_subagent_transcript_into_stream(
    turns: &mut TurnsState,
    chat_id: &str,
    update: &aiden_transcript_core::subagent_transcript::SubagentTranscriptUpdateV1,
    clock: &dyn aiden_core::Clock,
) -> Option<aiden_transcript_core::subagent_transcript::LiveSubagentTranscripts> {
    let stream_id = turns.live.values().find(|live| live.chat_id == chat_id).and_then(|live| live.stream_id.clone())?;
    let stream = live_reply_stream(&mut turns.live_streams, &stream_id, chat_id, clock);
    let mut payload = aiden_json::Object::new();
    payload.insert("streamId", Value::from(stream_id.as_str()));
    payload.insert("update", update.to_value());
    stream.handle(StreamChannel::SubagentTranscript, &Value::Object(payload), &DesktopStreamParser, clock);
    Some(stream.projection().subagent_transcripts.clone())
}

impl StreamPayloadParser for DesktopStreamParser {
    fn agents_instruction_notices(&self, value: Option<&Value>) -> Option<Value> {
        value.cloned()
    }
    fn context_pressure(&self, _value: &Value) -> Option<(String, Value)> {
        None
    }
    fn approval(&self, value: &Value) -> Option<Value> {
        let mut prompt = value.as_object()?.clone();
        prompt.remove("streamId");
        if let Some(offered) = value.get("scopes").and_then(Value::as_array) {
            let known = offered
                .iter()
                .filter_map(aiden_shared::tool_approval_scope::parse_tool_approval_scope)
                .map(|scope| Value::from(scope.as_str()))
                .collect();
            prompt.insert("scopes", Value::Array(known));
        }
        Some(Value::Object(prompt))
    }
    fn questionnaire(&self, _value: &Value) -> Option<Value> {
        None
    }
    fn todo(&self, value: Option<&Value>) -> Option<(String, Value)> {
        let value = value?;
        let snapshot = aiden_composer_core::todo::parse_todo_snapshot_view(value)?;
        Some((snapshot.chat_id, value.clone()))
    }
    fn artifact(&self, value: &Value) -> Option<Value> {
        aiden_chats::chat_artifacts::parse_chat_artifact_event_v1(value).map(|_| value.clone())
    }
}

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs an already-ready future without an executor: [`start_generation_and_maybe_title`] only
/// registers the generation (the `StartTurn` command) and hands off the lease, both synchronous,
/// so its first poll is its last.
fn block_on_ready<F: std::future::Future>(future: F) -> F::Output {
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut context) {
        std::task::Poll::Ready(output) => output,
        std::task::Poll::Pending => panic!("the desktop generation start must register synchronously"),
    }
}

/// `finally { if (!committed) turn.release(); }` for the desktop send: a lease that was not
/// handed to the generation is released and settled on every early return.
struct LeaseGuard(Option<ChatTurnLease>);

impl LeaseGuard {
    fn new(lease: ChatTurnLease) -> Self {
        Self(Some(lease))
    }

    /// The held lease; a revoked one reports the same copy TS throws.
    fn held(&self) -> Result<&ChatTurnLease, String> {
        self.0.as_ref().ok_or_else(|| "This message turn is no longer available.".to_owned())
    }

    fn reserve_append_payload(&self, bytes: f64) -> Result<(), String> {
        self.held()?.reserve_append_payload(bytes).map_err(|e| e.to_string())
    }

    fn reserve_skill_preparation(&self) -> Result<(), String> {
        self.held()?.reserve_skill_preparation().map_err(|e| e.to_string())
    }

    fn prepare_skill_invocation(
        &self,
        invocation: aiden_chat_orchestration::admission::PreparedSkillInvocation,
    ) -> Result<(), String> {
        self.held()?.prepare_skill_invocation(invocation).map_err(|e| e.to_string())
    }

    fn is_active(&self) -> bool {
        self.0.as_ref().is_some_and(ChatTurnLease::is_active)
    }

    fn settle(&self) -> Result<(), String> {
        let Some(lease) = &self.0 else { return Ok(()) };
        lease.settle_async_work(false).map_err(|e| e.to_string())
    }

    fn take(&mut self) -> Option<ChatTurnLease> {
        self.0.take()
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        if let Some(lease) = self.0.take() {
            drop(lease.release());
            drop(lease.settle_async_work(false));
        }
    }
}

/// TS `llmClient.start(streamId, params, owner, desktopChatExecutionOptions(...))`: the append
/// lease is handed to the generation registration, the `StartTurn` command, and released there.
struct DesktopGenerationStart {
    admission: ChatTurnAdmission,
    /// The lease while registration has not happened yet (a failed registration keeps it).
    lease: std::sync::Mutex<Option<ChatTurnLease>>,
    commands: aiden_chat_orchestration::CommandSender,
    ui: crate::app::UiSender,
    /// The renderer document that owns the generation (`chatGenerationOwner`), or the owed
    /// turn's `owed:<stream>` identity.
    owner_id: String,
    chat_id: String,
    turn_id: String,
    params: StartTurnParams,
    extensions: Arc<crate::turns::extensions::DesktopExtensions>,
    on_turn_accepted: Arc<dyn Fn() + Send + Sync>,
    /// Why the handoff did not register the generation, for the caller's error.
    refusal: std::sync::Mutex<Option<String>>,
    /// `chatTitleService` (`None` until the background services start: the seed title stays).
    titles: Option<aiden_chat_orchestration::title::ChatTitleService>,
    /// `configStore`: a prepared skill is checked against the saved switch once more.
    stores: Arc<aiden_config::PortableConfigStores>,
}

impl DesktopGenerationStart {
    fn take_lease(&self) -> Option<ChatTurnLease> {
        lock(&self.lease).take()
    }

    fn take_refusal(&self) -> Option<String> {
        lock(&self.refusal).take()
    }
}

impl Drop for DesktopGenerationStart {
    fn drop(&mut self) {
        if let Some(lease) = self.take_lease() {
            drop(lease.release());
            drop(lease.settle_async_work(false));
        }
    }
}

impl ChatGenerationStartDependencies for DesktopGenerationStart {
    fn start<'a>(
        &'a self,
        stream_id: &'a str,
        _params: &'a ChatGenerationStartParams,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        // `chatTurnAdmission.handoff(chatId, turnId, ownerId, registerGeneration)`: register the
        // generation and release the append lease as one synchronous operation.
        let registered = self.admission.handoff(&self.chat_id, &self.turn_id, &self.owner_id, |skill, release| {
            let chat_id = self.chat_id.clone();
            let reply_stream_id = stream_id.to_owned();
            let ui = self.ui.clone();
            let mut params = self.params.clone();
            if let Some(prepared) = skill {
                params.content = JsString::from(skills::prepared_prompt_for_generation(&self.stores, prepared)?);
            }
            let accepted = Arc::clone(&self.on_turn_accepted);
            self.extensions.begin_turn(&chat_id, stream_id, &params.provider_id, &params.model);
            let sent = self.commands.send(AgentCommand::StartTurn {
                stream_id: stream_id.to_owned(),
                owner: owner(),
                params: Box::new(params),
                reply: Box::new(move |result| {
                    release.release();
                    ui.send(crate::app::UiEvent::Turns(Event::Started { chat_id, stream_id: reply_stream_id, result }))
                }),
            });
            if !sent {
                return Err("Aiden could not start this response.".to_owned());
            }
            accepted();
            Ok(())
        });
        let started = match registered {
            Ok(true) => {
                // The handoff finalized the lease; drop our handle so `Drop` leaves it alone.
                drop(self.take_lease());
                true
            }
            Ok(false) => false,
            Err(failure) => {
                *lock(&self.refusal) = Some(failure.to_string());
                false
            }
        };
        Box::pin(std::future::ready(started))
    }

    fn start_title(&self, input: ChatTitleStartInput) {
        // `chatTitleService.startForFirstTurn`: `AppendMeta::auto_title` seeded the title from
        // the first user text; the model's title replaces that seed on the service's own thread
        // (up to `TITLE_TIMEOUT_MS`), so the window never waits for it.
        if let Some(titles) = &self.titles {
            titles.start_for_first_turn(&input.chat_id, &input.provider_id, &input.model);
        }
    }
}

impl App {
    /// `createPendingAttentionRecorder({ runs, log, now, onChange })`.
    pub(crate) fn pending_attention_recorder(&self) -> PendingAttentionRecorder {
        let ui = self.services.ui.clone();
        PendingAttentionRecorder::new(
            Arc::clone(&self.services.host_runs),
            Arc::clone(&self.services.detached_prompts),
            {
                let clock = self.env.clock.clone();
                Arc::new(move || clock.now_ms() as f64)
            },
            Some(Arc::new(move || {
                ui.send(crate::app::UiEvent::App(crate::app::AppEvent::PendingAttentionChanged));
            })),
        )
    }

    /// `hostRunRegistry.begin({ runId, chatId, origin })` for a turn this window started; what the
    /// previous run left unanswered is moot.
    fn begin_host_run(&self, chat_id: &str, stream_id: &str) {
        self.services.run_records.begin(
            stream_id,
            chat_id,
            aiden_remote_server::run_records::RunRecordOrigin::Renderer,
        );
        // A running session's task state is published only through its durable callback; the
        // progress channel still needs to know the chat's current generation.
        self.services.progress_events.begin(chat_id, stream_id);
        self.pending_attention_recorder().run_began(chat_id);
    }

    /// The card lifetimes of `chat-owed-turn-prompts.ts`: a card of a turn Aiden started itself
    /// that nobody answered in time (an owed turn's after 5 minutes, a goal round's after 30) is
    /// denied, or its question closed, as the host, so the run goes on. The goal hears its round's
    /// card went unanswered (`goalLoop.promptExpired`) and stops at Needs you.
    fn expire_owed_turn_cards(&mut self, tx: &mut rune::Tx) -> bool {
        use aiden_chat_orchestration::owed_turn_approvals::TurnPromptKind;
        let now = self.env.clock.now_ms() as f64;
        let (expired, next) = aiden_chat_orchestration::owed_turn_approvals::expired_turn_prompts(
            &self.services.host_runs,
            &self.services.owed_runs,
            now,
        );
        if let Some(next) = next {
            tx.wake_after(std::time::Duration::from_millis((next - now).max(16.0).ceil() as u64));
        }
        if expired.is_empty() {
            return false;
        }
        for card in expired {
            match card.kind {
                TurnPromptKind::Approval => {
                    // `recordRunAttentionResolved(..., { kind: "approval", decision: "deny" })` now,
                    // so the next poll does not deny it again before the gate's reply lands.
                    self.services.run_records.approval_resolved(&card.id, "deny");
                    self.decide(&ApprovalReply { approval_id: card.id, decision: Decision::Deny, scope: None });
                }
                TurnPromptKind::Question => {
                    let closed = aiden_json::json!({
                        "version": 1, "promptId": card.id.as_str(), "cancelled": true, "answers": []
                    });
                    self.services.extensions.respond_question_as_host(&card.id, &closed);
                    self.services.run_records.resolve_attention(&card.id);
                }
            }
            if card.goal_unanswered {
                self.goals.engine.goal_loop.prompt_expired(&card.chat_id);
            }
        }
        self.services.ui.try_send(crate::app::UiEvent::App(crate::app::AppEvent::PendingAttentionChanged));
        true
    }

    /// `goalNeedsYou(chatId)`: the chat's goal when it stopped at Needs you.
    pub fn goal_needs_you(&self, chat_id: &str) -> Option<GoalNeedsYou> {
        let goal = self.goals.engine.goal_loop.get(chat_id)?;
        if goal.status != aiden_goals::GoalStatus::NeedsYou {
            return None;
        }
        Some(GoalNeedsYou {
            since: goal.updated_at as f64,
            reason: goal.reason.clone().unwrap_or_else(|| "The keep-going goal needs you".to_owned()),
        })
    }

    fn interrupted_run_waits(&self, chat_ids: &[String]) -> std::collections::HashMap<String, InterruptedRunWaits> {
        let snapshot = self.services.interrupted_waits.snapshot();
        read_interrupted_run_waits(
            chat_ids,
            &snapshot,
            &crate::turns::interrupted::EffectRunSource(&self.services.effects),
            Some(&|error: &str| eprintln!("aiden: could not read interrupted waits for the Inbox: {error}")),
        )
    }

    /// `chats:pendingAttention(ids)`: what each listed local chat is waiting on, for the Inbox,
    /// the Dock badge and the Remote's attention rows. Chats this host does not have, and chats
    /// waiting on nothing, are left out.
    pub fn pending_attention(&self, ids: Option<&Value>) -> Result<Vec<ChatPendingAttention>, String> {
        let requested = parse_pending_attention_ids(ids)?;
        if requested.is_empty() {
            return Ok(Vec::new());
        }
        let runs = Arc::clone(&self.services.host_runs);
        let detached = Arc::clone(&self.services.detached_prompts);
        let interrupted = self.interrupted_run_waits(&requested);
        let goals: HashMap<String, GoalNeedsYou> =
            requested.iter().filter_map(|id| self.goal_needs_you(id).map(|goal| (id.clone(), goal))).collect();
        Ok(pending_attention_for_chats(
            &requested,
            |id| self.services.chats.get_meta(id).ok().flatten().is_some(),
            |chat_id| ChatPendingAttentionSources {
                runs: &runs,
                detached: &detached,
                interrupted: interrupted.get(chat_id).cloned(),
                goal: goals.get(chat_id).cloned(),
            },
        ))
    }

    /// `chats:dismissDetachedAttention(id)`: the person dismissed the chat's Unavailable rows.
    pub fn dismiss_detached_attention(&self, chat_id: &str) -> bool {
        dismiss_detached_attention(&self.services.detached_prompts, chat_id)
    }

    /// `liveRunAttention(chatId)`: a paired device's Inbox signal (never this Mac's own rows).
    pub fn live_run_attention(&self, chat_id: &str) -> Option<LiveRunAttention> {
        live_run_attention(chat_id, &self.services.host_runs)
    }

    /// `createRendererChatMutationHandlers`'s append frame over the desktop's real chat store, turn
    /// admission, staged-artifact guard and generation ownership: the renderer's `chats:appendMessage`
    /// channel as the Rune desktop reaches it.
    fn renderer_chat_mutations(&self, chat_id: &str) -> RendererChatMutations {
        let store: Arc<dyn RendererChatStore> = self.services.chats.clone();
        let generation_busy = self.services.background.as_ref().is_some_and(|bg| bg.service.is_busy(chat_id));
        let chat_generating: ChatGenerating = Arc::new(move |_chat_id: &str| generation_busy);
        let mut workspace_ids: Vec<String> = self.workspaces.iter().map(|workspace| workspace.id.clone()).collect();
        workspace_ids.push(aiden_chats::store::DEFAULT_WORKSPACE_ID.to_owned());
        let workspace_exists: WorkspaceExists =
            Arc::new(move |id: &str| workspace_ids.iter().any(|workspace| workspace == id));
        let unpersisted = self.turns.unpersisted_image_chats.clone();
        let artifacts = Arc::clone(&self.services.display_image_artifacts);
        let unavailable = !matches!(
            artifacts.availability(),
            Ok(aiden_chats::display_image_store::DisplayImageAvailability::Available)
        );
        let unresolved_gui_artifact_message: UnresolvedArtifactMessage = Arc::new(move |chat: &str| {
            if unavailable {
                return Some(recovery::VISUAL_ARTIFACT_STAGING_UNAVAILABLE_MESSAGE.to_owned());
            }
            if unpersisted.contains(chat) || artifacts.has_pending(chat).unwrap_or(false) {
                return Some(recovery::IMAGE_RECOVERY_PENDING_SEND_MESSAGE.to_owned());
            }
            None
        });
        // `artifactRecoveryMessage(unresolved, recoveredMessage)` (`gui-artifact-recovery.ts`).
        let artifact_recovery_message: ArtifactRecoveryMessage = Arc::new(|unresolved: &str, recovered: &str| {
            if unresolved.contains("could not be recovered") {
                return recovered.to_owned();
            }
            unresolved.replace(
                "Open Aiden's developer log to locate",
                "Open Settings → About → Diagnostics and choose Reveal to locate",
            )
        });
        RendererChatMutations::new(RendererChatMutationDeps {
            store,
            admission: self.services.admission.clone(),
            ids: Arc::clone(&self.env.ids),
            unresolved_gui_artifact_message,
            artifact_recovery_message,
            chat_generating,
            workspace_exists,
        })
    }

    fn workspace_of(&self, id: Option<&str>) -> Option<&WorkspaceEntry> {
        id.and_then(|id| self.workspaces.iter().find(|w| w.id == id))
    }

    /// `memoryStore.replaceChatMetadata(scope, chatId, memoryMetadataForChat(chat))`: index the
    /// chat's visible transcript and artifact labels for `recall_memory`. Best effort — memory is
    /// an optional local context source and never fails a turn.
    fn index_chat_memory(&self, chat_id: &str, workspace_id: Option<&str>) {
        let settings_doc = self.services.stores.settings.load().ok();
        let local_doc = self.services.stores.local.load().ok();
        let meta = self.services.chats.get_meta(chat_id).ok().flatten();
        let meta_workspace =
            meta.as_ref().and_then(|m| m.get("workspaceId")).and_then(Value::as_str).map(str::to_owned);
        let bot_id = meta.as_ref().and_then(|m| m.get("botId")).and_then(Value::as_str).map(str::to_owned);
        let workspace_id = workspace_id
            .map(str::to_owned)
            .or(meta_workspace)
            .unwrap_or_else(|| aiden_memory::DEFAULT_CHAT_WORKSPACE_ID.to_owned());
        let policy =
            generation::ConfigMemoryPolicy { settings_doc: settings_doc.as_ref(), local_doc: local_doc.as_ref() };
        if !aiden_memory::memory_enabled_for_chat(&policy, bot_id.as_deref(), Some(&workspace_id)) || bot_id.is_some() {
            return;
        }
        let workspace = self.workspace_of(Some(&workspace_id));
        let folder = workspace
            .and_then(|workspace| workspace.folder_path.as_deref())
            .filter(|folder| !folder.is_empty())
            .map(std::path::Path::new);
        let no_workspace = workspace.is_some_and(|workspace| workspace.no_workspace);
        let Ok(scope) = aiden_memory::memory_scope_for_chat(Some(&workspace_id), None, folder, no_workspace) else {
            return;
        };
        let Some(chat) = self.services.chats.get(chat_id).ok().flatten() else { return };
        let memory_chat = memory_chat_from_value(chat_id, &Value::Object(chat));
        let documents = aiden_memory::memory_metadata_for_chat(&memory_chat);
        if let Err(error) = self.services.memory.replace_chat_metadata(&scope, chat_id, &documents) {
            eprintln!("aiden: memory indexing for {chat_id} failed: {error}");
        }
    }

    /// The approvals of `chat_id`, wherever they are kept.
    fn approvals_of(&mut self, chat_id: &str) -> &mut ApprovalsState {
        if chat_id == self.approvals_owner {
            &mut self.approvals
        } else {
            self.approvals_by_chat.entry(chat_id.to_owned()).or_default()
        }
    }

    /// Sends `text` in the composer's chat: creates the draft chat on its first message,
    /// saves the message, and starts a turn.
    pub fn send_message(&mut self, text: &str) -> Result<(), String> {
        self.send_message_with(text, Vec::new())
    }

    /// [`App::send_message`] with the draft's attachments, saved on the user message and handed
    /// to the turn (`onSend(text, attachments)` in `chat-pane.tsx`).
    pub fn send_message_with(&mut self, text: &str, attachments: Vec<Attachment>) -> Result<(), String> {
        self.send_message_with_skill(text, attachments, None)
    }

    /// NOTE O-browser5a: [`App::send_message_with_skill`] carrying the draft's grabbed browser
    /// elements (`onSend(text, attachments, skill, { grabbedElements })`).
    pub fn send_message_with_grabbed(
        &mut self,
        text: &str,
        attachments: Vec<Attachment>,
        selected_skill: Option<aiden_slash::core::SelectedSkillInvocation>,
        grabbed_elements: &[aiden_shared::browser_element_grab::GrabbedElementContextV1],
    ) -> Result<(), String> {
        self.turns.next_grabbed_elements = grabbed_elements.iter().map(|e| e.to_aiden_value()).collect();
        let result = self.send_message_with_skill(text, attachments, selected_skill);
        self.turns.next_grabbed_elements.clear();
        result
    }

    /// [`App::send_message_with`] carrying an optional explicitly selected `$skill` invocation.
    pub fn send_message_with_skill(
        &mut self,
        text: &str,
        attachments: Vec<Attachment>,
        selected_skill: Option<aiden_slash::core::SelectedSkillInvocation>,
    ) -> Result<(), String> {
        let chat_id = self.composer_chat_id();
        let trimmed = text.trim_start();
        if let Some(rest) = trimmed.strip_prefix("/btw")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            btw::start_btw_from_slash(self, rest.trim());
            return Ok(());
        }
        // NOTE S-final2: `parseGoalCommand` from `renderer/shared/goal.ts` (aiden-goals).
        if let Some(cmd) = aiden_goals::parse_goal_command(text) {
            use aiden_chat_orchestration::goal::GoalSource;
            use aiden_goals::GoalCommand;
            match cmd {
                GoalCommand::Set { objective } => {
                    // `composer.tsx`: finish the current answer first.
                    if self.turns.live.contains_key(&chat_id) {
                        self.toast_now(
                            crate::app::ToastKind::Info,
                            "Finish the current answer first, then set the goal.",
                            None,
                        );
                        return Err("Finish the current answer first, then set the goal.".to_owned());
                    }
                    let was_draft = self.open_chat_id().is_none();
                    // NOTE S-final2: the objective is the person's message; the goal is set once
                    // it is saved (the chat exists then), before its answer starts, so the
                    // objective's turn carries the kickoff note (`chat-pane.tsx` `options.goal`).
                    self.queue_goal_for_send(&chat_id, &objective, GoalSource::Slash);
                    if let Err(error) = self.start_turn_with_skill(&chat_id, &objective, attachments, selected_skill) {
                        self.goals.pending_goal = None;
                        return Err(error);
                    }
                    if was_draft {
                        self.commit_draft_send(&chat_id);
                    }
                    if self.open_chat_id() != Some(chat_id.as_str()) {
                        self.enter_promoted_chat(&chat_id);
                        self.draft_id = self.env.ids.uuid();
                        self.sync_current_draft(None);
                    }
                    self.transcript.chat_id = self.composer_chat_id();
                    self.reload_transcript();
                    self.sync();
                    return Ok(());
                }
                other => return self.goal_command(&chat_id, other),
            }
        }
        if let Some(command) = aiden_chat_orchestration::goal::parse_until_command(text) {
            self.set_goal_check(&chat_id, &command)?;
            return Ok(());
        }
        let was_draft = self.open_chat_id().is_none();
        self.start_turn_with_skill(&chat_id, text, attachments, selected_skill)?;
        let held = self.turns.test_seams.pending_post_append.iter().any(|p| p.chat_id == chat_id);
        if held {
            self.sync();
            return Ok(());
        }
        if was_draft {
            self.commit_draft_send(&chat_id);
        }
        if self.open_chat_id() != Some(chat_id.as_str()) {
            self.enter_promoted_chat(&chat_id);
            self.draft_id = self.env.ids.uuid();
            self.sync_current_draft(None);
        }
        self.transcript.chat_id = self.composer_chat_id();
        self.reload_transcript();
        self.sync();
        Ok(())
    }

    /// Sends a follow-up turn directly to `chat_id` (used by keep-going goal rounds).
    pub fn send_message_to_chat(&mut self, chat_id: &str, text: &str) -> Result<(), String> {
        self.start_turn_with(chat_id, text, Vec::new())?;
        if self.transcript.chat_id == chat_id {
            self.reload_transcript();
        }
        self.sync();
        Ok(())
    }

    /// Removes a queued message of the composer's chat.
    pub fn remove_queued(&mut self, id: &str) {
        crate::turns::queue::remove(self, id);
    }

    /// [`App::send_message`] carrying the message's attachments: they are saved on the user message
    /// and passed in `StartTurnParams.attachments` (queued follow-ups keep theirs, as TS
    /// `deliverQueuedMessage` does). [`crate::turns::queue::tick`] delivers queued rows through
    /// this same function.
    ///
    /// This is the TS desktop send order: `beginChatTurn` admits the turn, the user message is
    /// appended under its lease, `turn.settleAsyncWork()` marks the append settled, and
    /// `startGenerationAndMaybeTitle` hands the lease to the generation registration
    /// (`chatTurnAdmission.handoff`), releasing it there.
    pub(crate) fn start_turn_with(
        &mut self,
        chat_id: &str,
        text: &str,
        attachments: Vec<Attachment>,
    ) -> Result<(), String> {
        self.start_turn_with_skill(chat_id, text, attachments, None)
    }

    pub(crate) fn start_turn_with_skill(
        &mut self,
        chat_id: &str,
        text: &str,
        attachments: Vec<Attachment>,
        selected_skill: Option<aiden_slash::core::SelectedSkillInvocation>,
    ) -> Result<(), String> {
        self.start_turn_inner(chat_id, text, attachments, selected_skill, None, false)
    }

    /// NOTE R-github: TS `notice-delivery-main.ts` `startTurn`: a follow-up notice (check-back,
    /// followed pull request) is saved as the chat's user message with its `notice` card under a
    /// main-owned lease (the renderer append contract refuses `notice`), then the turn starts.
    pub(crate) fn start_turn_with_notice(&mut self, chat_id: &str, text: &str, notice: Value) -> Result<(), String> {
        self.start_turn_inner(chat_id, text, Vec::new(), None, Some(notice), false)?;
        if self.transcript.chat_id == chat_id {
            self.reload_transcript();
        }
        self.reload_chats();
        self.sync();
        Ok(())
    }

    /// Starts a turn in a started chat driven by its lead chat (`fromLeadChat: true`).
    pub(crate) fn start_turn_from_lead_chat(&mut self, chat_id: &str, text: &str) -> Result<String, String> {
        self.start_turn_inner(chat_id, text, Vec::new(), None, None, true)?;
        if self.transcript.chat_id == chat_id {
            self.reload_transcript();
        }
        let stream_id = self
            .turns
            .live
            .get(chat_id)
            .and_then(|live| live.stream_id.clone())
            .ok_or_else(|| "The started chat turn did not start.".to_owned())?;
        Ok(stream_id)
    }

    fn start_turn_inner(
        &mut self,
        chat_id: &str,
        text: &str,
        attachments: Vec<Attachment>,
        selected_skill: Option<aiden_slash::core::SelectedSkillInvocation>,
        notice: Option<Value>,
        from_lead_chat: bool,
    ) -> Result<(), String> {
        // NOTE O-browser5a: only a person's own send carries grabbed browser elements.
        let grabbed_elements = std::mem::take(&mut self.turns.next_grabbed_elements);
        let grabbed_elements = if notice.is_none() && !from_lead_chat { grabbed_elements } else { Vec::new() };
        let input_source = std::mem::take(&mut self.turns.next_input_source);
        let input_source = if notice.is_none() && !from_lead_chat { input_source } else { None };
        if self.services.background.is_none() {
            return Err("Aiden is still starting. Try again in a moment.".to_owned());
        }
        // An existing chat sends on its own model/effort (`chatModelSelectionFor`); a new one
        // takes the desktop's selected model.
        // NOTE R-sched-A1: a scheduled task's turn runs on the task's pinned model.
        let scheduled_override = crate::schedule_runtime::take_model_override(self, chat_id);
        let scheduled = scheduled_override.is_some();
        let selection = scheduled_override.unwrap_or_else(|| self.chat_model_selection_for(chat_id));
        // NOTE R-github: borrowed after the override, which needs `&mut self`.
        let Some(background) = &self.services.background else {
            return Err("Aiden is still starting. Try again in a moment.".to_owned());
        };
        if selection.model.is_empty() {
            return Err(CHOOSE_MODEL.to_owned());
        }
        if self.turns.live.contains_key(chat_id) {
            return Err("A reply is already running in this chat.".to_owned());
        }
        if self.services.deleting_chats.is_deleting(chat_id) {
            return Err("This chat is being deleted.".to_owned());
        }
        recovery::guard_image_recovery_send(self, chat_id)?;
        if recovery::is_append_reconciliation_required(self, chat_id) {
            return Err(recovery::APPEND_RECONCILIATION_COMPOSER.to_owned());
        }
        let commands = background.commands.clone();
        // TS `beginChatTurn(chatId, turnId, ownerId)` passes `chatHasGenerationOwnership(chatId)`:
        // a chat the service already generates for admits no append lease.
        let generation_busy = background.service.is_busy(chat_id);
        let chat_id = chat_id.to_owned();
        let workspace_id = match self.services.chats.get_meta(&chat_id) {
            Ok(Some(meta)) => meta.get("workspaceId").and_then(Value::as_str).map(str::to_owned),
            _ => self.composer_snap.active_workspace_id.clone(),
        };
        crate::workspace_folder::check_before_send(self, &chat_id, workspace_id.as_deref())?;
        let provider_id = selection.provider_id.clone();
        let model = selection.model.clone();
        let history = self.read_chat_messages(&chat_id)?;
        // The ordinary send is the renderer's `chats:appendMessage` channel
        // (`RendererChatMutations::begin_append` + `commit_leased`); an explicit `$skill` send uses
        // the desktop's own skill frame, which that channel refuses (TS commits it through
        // `commitSkillInvocationForAppend`). Both admit the turn under `meta.turnId`; the append
        // frame mints the saved user message id (`userMessageId`).
        let turn_id = self.env.ids.uuid();
        let mut message_id = turn_id.clone();
        let mut lease: Option<LeaseGuard> = None;
        let mut prepared_skill = None;
        // NOTE R-git2: a draft's first send is `chats:createWithFirstMessage`
        // (`createFirstMessageCommitter`): the chat and its first message are saved as one durable
        // transaction under the draft's turn, never as an empty chat plus an append. A notice
        // Aiden writes itself keeps the append frame.
        let draft_send = notice.is_none()
            && !from_lead_chat
            && workspace_id.as_deref().is_some_and(|id| !id.is_empty())
            && self.services.chats.get_meta(&chat_id).ok().flatten().is_none();
        if !draft_send && (selected_skill.is_some() || notice.is_some() || from_lead_chat) {
            let Some(begin) =
                self.services.admission.try_begin(&chat_id, &turn_id, crate::app::DOCUMENT_ID, generation_busy)
            else {
                return Err("Wait for the previous response to finish saving before sending again.".to_owned());
            };
            let guard = LeaseGuard::new(begin);
            guard.reserve_append_payload(
                (text.len() + attachments.iter().map(|a| a.name.len()).sum::<usize>() + 1_024) as f64,
            )?;
            if let Some(selected) = selected_skill.as_ref() {
                let Some(skills) = self.services.skills.as_ref() else {
                    return Err("Skills are unavailable.".to_owned());
                };
                let chat_workspace_id = workspace_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| "This chat does not have a valid workspace for skill invocation.".to_owned())?;
                guard.reserve_skill_preparation()?;
                let prepared = crate::turns::skills::prepare_skill_for_append(
                    skills,
                    selected,
                    chat_workspace_id,
                    text,
                    &attachments,
                    &message_id,
                )?;
                guard.prepare_skill_invocation(prepared.clone())?;
                prepared_skill = Some(prepared);
            }
            lease = Some(guard);
        }
        self.turns.turn_errors.remove(&chat_id);
        let was_draft = self.services.chats.get_meta(&chat_id).ok().flatten().is_none();
        let intent = self.turns.test_seams.intent_for(&chat_id);
        // TS `firstDraft`: the pane's own first send; a chat created elsewhere has no view owner.
        let view_owned = was_draft && self.composer_chat_id() == chat_id;
        if was_draft && !draft_send && selected_skill.is_some() && !lease.as_ref().is_some_and(LeaseGuard::is_active) {
            return Err("The workspace or message turn changed before the chat could be saved.".to_owned());
        }
        // The ordinary send takes its lease in `begin_append`, after the draft is saved below; a
        // chat that is already held must refuse first, so a refused first send saves no chat.
        if lease.is_none() && (generation_busy || self.services.admission.is_admitted(&chat_id)) {
            return Err("Wait for the previous response to finish saving before sending again.".to_owned());
        }
        if was_draft {
            // The first chat of a profile creates `chats/` (0700), as the TS store's first write does.
            crate::write_guard::check(&self.paths.user_data.join("chats").join("index.json"), &self.paths);
            let chats_dir = self.paths.user_data.join("chats");
            aiden_fs::ensure_private_directory(
                &chats_dir,
                aiden_fs::Existing::Harden,
                &self.paths.home,
                &self.paths.user_data,
            )
            .map_err(|e| e.to_string())?;
        }
        if was_draft && !draft_send {
            self.services
                .chats
                .create(NewChat {
                    id: Some(chat_id.clone()),
                    workspace_id: workspace_id.clone(),
                    provider_id: Some(provider_id.clone()),
                    model: Some(model.clone()),
                    ..NewChat::default()
                })
                .map_err(|e| e.to_string())?;
        }
        if self.turns.test_seams.fail_next_append_indeterminate {
            self.turns.test_seams.fail_next_append_indeterminate = false;
            recovery::mark_append_reconciliation_required(self, &chat_id);
            self.sync();
            return Err(recovery::APPEND_RECONCILIATION_COMPOSER.to_owned());
        }
        if draft_send {
            let (saved_id, committed_lease) =
                self.commit_draft_first_message(&crate::turns::first_message::DraftFirstSend {
                    chat_id: &chat_id,
                    workspace_id: workspace_id.as_deref().unwrap_or_default(),
                    provider_id: &provider_id,
                    model: &model,
                    thinking_level: selection.thinking_level.as_deref(),
                    turn_id: &turn_id,
                    text,
                    attachments: &attachments,
                    skill: selected_skill.as_ref(),
                    grabbed_elements: &grabbed_elements,
                    input_source: input_source.as_deref(),
                })?;
            message_id = saved_id;
            lease = committed_lease.map(LeaseGuard::new);
        } else if let Some(guard) = lease.as_ref() {
            let mut message = aiden_json::json!({
                "id": message_id,
                "role": "user",
                "content": text,
                "createdAt": self.now() as f64,
            });
            if !attachments.is_empty()
                && let (Some(object), Ok(saved)) = (message.as_object_mut(), aiden_json::to_value(&attachments))
            {
                object.insert("attachments", saved);
            }
            if !grabbed_elements.is_empty()
                && let Some(object) = message.as_object_mut()
            {
                object.insert("grabbedElements", Value::Array(grabbed_elements.clone()));
            }
            if let (Some(source), Some(object)) = (input_source.as_deref(), message.as_object_mut()) {
                object.insert("inputSource", Value::from(source));
            }
            if let (Some(notice), Some(object)) = (notice.as_ref(), message.as_object_mut()) {
                object.insert("notice", notice.clone());
            } else if from_lead_chat && let Some(object) = message.as_object_mut() {
                object.insert("fromLeadChat", Value::Bool(true));
            }
            if let Some(prepared) = prepared_skill.as_ref()
                && let Some(object) = message.as_object_mut()
            {
                object.insert(
                    "skill",
                    aiden_json::json!({
                        "version": 1,
                        "name": prepared.provenance.name,
                        "source": prepared.provenance.source,
                    }),
                );
            }
            // `isCurrent: () => turn.isActive()`: the append lands only while the turn holds the chat.
            let is_current = || guard.is_active();
            // A payload can install before a later directory/index durability step reports
            // failure; the transaction-aware read then proves the send committed.
            let append_result = aiden_chats::append_commit::append_chat_message_with_reconciliation(
                &message_id,
                || {
                    self.services.chats.append_message(
                        &chat_id,
                        &message,
                        AppendMeta {
                            provider_id: Some(provider_id.clone()),
                            model: Some(model.clone()),
                            auto_title: true,
                            is_current: Some(&is_current),
                            ..AppendMeta::default()
                        },
                    )
                },
                || self.services.chats.get(&chat_id),
            );
            if let Err(e) = append_result {
                if matches!(e, aiden_chats::store::ChatStoreError::ReconciliationRequired { .. })
                    || aiden_chats::append_commit::is_append_reconciliation_required_error(&e)
                {
                    recovery::mark_append_reconciliation_required(self, &chat_id);
                    self.sync();
                }
                return Err(e.to_string());
            }
            // `commitSkillInvocationForAppend` → `reportSkillUsed`: once the skill turn's message
            // is saved; a user skill reports only its source, a bundled one its lowercased name.
            if let Some(prepared) = prepared_skill.as_ref() {
                let event = aiden_skills::invocation::skill_used_event(&prepared.provenance);
                let mut props = Object::new();
                props.insert("source", event.source.into());
                if let Some(skill_id) = event.skill_id {
                    props.insert("skill_id", skill_id.into());
                }
                self.services.analytics.track_raw("skill_used", Some(&props));
            }
            // `turn.settleAsyncWork()`: the append is settled, so the lease can hand off.
            guard.settle()?;
        } else {
            let mut message = Object::new();
            message.insert("role", "user".into());
            message.insert("content", text.into());
            if !attachments.is_empty()
                && let Ok(saved) = aiden_json::to_value(&attachments)
            {
                message.insert("attachments", saved);
            }
            if !grabbed_elements.is_empty() {
                message.insert("grabbedElements", Value::Array(grabbed_elements.clone()));
            }
            let mut meta = Object::new();
            meta.insert("providerId", provider_id.clone().into());
            meta.insert("model", model.clone().into());
            meta.insert("autoTitle", true.into());
            meta.insert("turnId", turn_id.clone().into());
            if let Some(source) = input_source.as_deref() {
                meta.insert("inputSource", source.into());
            }
            let mutations = self.renderer_chat_mutations(&chat_id);
            let appended = mutations
                .begin_append(
                    &self.renderer_owner,
                    Some(&aiden_json::json!(chat_id.as_str())),
                    Some(&Value::Object(message)),
                    Some(&Value::Object(meta)),
                )
                .and_then(|pending| pending.commit_leased());
            match appended {
                Ok(frame) => {
                    message_id = frame.message_id;
                    lease = Some(LeaseGuard::new(frame.lease));
                }
                Err(error) => {
                    let blocked = aiden_protocol::chat_message_contract::append_reconciliation_failure_message(
                        aiden_protocol::chat_message_contract::AppendReconciliationFailureKind::Blocked,
                    );
                    if error.0 == blocked {
                        recovery::mark_append_reconciliation_required(self, &chat_id);
                        self.sync();
                    }
                    return Err(error.0);
                }
            }
        }
        // The person wrote in it, so a snoozed chat is back. Never fails the send; Pin and Done stay.
        if notice.is_none() && self.inbox.triage_store.wake(&chat_id).unwrap_or(false) {
            self.inbox.reload_snapshot();
        }
        // `reportChatMessageSent`: a person's message that started a turn. A notice Aiden wrote
        // itself is not counted; a scheduled task's turn reports `origin: schedule`.
        let analytics_origin = if notice.is_some() {
            None
        } else if scheduled {
            Some("schedule")
        } else {
            Some("desktop")
        };
        let item = recovery::PendingPostAppendStart {
            chat_id,
            was_draft,
            view_owned,
            workspace_id,
            provider_id,
            model,
            thinking_level: selection.thinking_level,
            text: text.to_owned(),
            attachments,
            message_id,
            turn_id,
            history,
            intent,
            lease: lease.and_then(|mut guard| guard.take()),
            analytics_origin,
            extra: {
                // `chatTurnAudience(options)`: a lead chat's send (`leadChatTurn`) and a scheduled
                // task's run (`scheduledRun`) are turns Aiden started.
                let mut extra = Object::new();
                if from_lead_chat {
                    extra.insert("leadChatTurn", Value::Bool(true));
                }
                if scheduled {
                    extra.insert("scheduledRun", Value::Bool(true));
                }
                extra
            },
        };
        if self.turns.test_seams.hold_after_append {
            self.turns.test_seams.hold_after_append = false;
            self.turns.test_seams.pending_post_append.push(item);
            return Ok(());
        }
        if !self.post_append_start_is_current(&item) {
            self.abandon_post_append_start(item);
            return Ok(());
        }
        if !from_lead_chat
            && notice.is_none()
            && let Some(bg) = self.services.background.as_ref()
        {
            self.services.child_chats.on_person_sent(
                item.chat_id.clone(),
                self.now().max(0) as u64,
                bg.runtime.handle(),
            );
        }
        self.start_post_append(commands, item);
        Ok(())
    }

    /// TS `handleSend` after `appendMessage`: `if (generationIntentRef.current !== generationIntent
    /// || (firstDraft && (!mountedRef.current || chatIdRef.current !== chatId)))` abandons the turn.
    /// Ordinary sends keep only the generation-intent guard (a Stop bumps it); a first draft send
    /// also needs the composer to still show its draft.
    fn post_append_start_is_current(&self, item: &recovery::PendingPostAppendStart) -> bool {
        self.turns.test_seams.intent_for(&item.chat_id) == item.intent
            && !(item.view_owned && self.composer_chat_id() != item.chat_id)
    }

    /// `chatsApi.abandonTurn`: the lease is released and an unpromoted draft is discarded.
    fn abandon_post_append_start(&mut self, item: recovery::PendingPostAppendStart) {
        if let Some(lease) = item.lease {
            drop(lease.release());
            drop(lease.settle_async_work(false));
        }
        if item.was_draft {
            self.cleanup_deleted_chat_state(&item.chat_id);
            self.shell_cores.drafts.discard(&item.chat_id);
            self.reload_chats();
        }
    }

    fn start_post_append(
        &mut self,
        commands: aiden_chat_orchestration::CommandSender,
        item: recovery::PendingPostAppendStart,
    ) {
        self.finish_post_append_start(
            commands,
            item.chat_id,
            item.workspace_id,
            item.provider_id,
            item.model,
            item.thinking_level,
            &item.text,
            item.attachments,
            item.message_id,
            item.turn_id,
            item.history,
            item.lease,
            item.analytics_origin,
            item.extra,
        );
    }

    /// Releases sends held by [`recovery::TurnTestSeams::hold_after_append`]; each goes through the
    /// same guard an unheld send does.
    pub fn release_pending_post_append_starts(&mut self) {
        let pending = std::mem::take(&mut self.turns.test_seams.pending_post_append);
        if pending.is_empty() {
            return;
        }
        for item in pending {
            if !self.post_append_start_is_current(&item) {
                self.abandon_post_append_start(item);
                continue;
            }
            if item.was_draft {
                self.commit_draft_send(&item.chat_id);
                if self.open_chat_id() != Some(item.chat_id.as_str()) {
                    self.enter_promoted_chat(&item.chat_id);
                    self.draft_id = self.env.ids.uuid();
                    self.sync_current_draft(None);
                }
            }
            let Some(commands) = self.services.background.as_ref().map(|b| b.commands.clone()) else {
                if let Some(lease) = item.lease {
                    drop(lease.release());
                    drop(lease.settle_async_work(false));
                }
                continue;
            };
            let chat_id = item.chat_id.clone();
            self.start_post_append(commands, item);
            if self.transcript.chat_id == chat_id {
                self.reload_transcript();
            }
        }
        self.sync();
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_post_append_start(
        &mut self,
        commands: aiden_chat_orchestration::CommandSender,
        chat_id: String,
        workspace_id: Option<String>,
        provider_id: String,
        model: String,
        thinking_level: Option<String>,
        text: &str,
        attachments: Vec<Attachment>,
        message_id: String,
        turn_id: String,
        history: Vec<aiden_json::Value>,
        lease: Option<ChatTurnLease>,
        analytics_origin: Option<&'static str>,
        extra: Object,
    ) {
        // NOTE S-final2: a `/goal` objective's goal is set now that its message is saved.
        self.set_pending_goal_before_start(&chat_id);
        // The turn's prompt-time `syncChatMessagesToPiSession` journals the saved history (with
        // its `aiden.chat-message.v1` markers); a fresh journal needs no separate seed.
        self.services.sessions.record_visible_history(&chat_id, &history);
        // TS `llm-client.ts`: `const folderPath = workspace?.folderPath;` binds hidden
        // `noWorkspace` chat folders too; `turns/tools.rs` gates coding tools on `permission != "none"`.
        if let Some(workspace) = self.workspace_of(workspace_id.as_deref()).cloned()
            && let Some(folder) = workspace.folder_path.as_deref().filter(|s| !s.is_empty())
        {
            lock(&self.services.tool_folders).insert(chat_id.clone(), PathBuf::from(folder));
            lock(&self.services.chat_workspaces).insert(chat_id.clone(), (workspace.id.clone(), PathBuf::from(folder)));
        } else {
            lock(&self.services.tool_folders).remove(&chat_id);
            lock(&self.services.chat_workspaces).remove(&chat_id);
        }
        // `memoryStore.replaceChatMetadata(...)` before the prompt's memory block is read.
        self.index_chat_memory(&chat_id, workspace_id.as_deref());
        let stream_id = self.env.ids.uuid();
        self.services.subagents.register_turn(&chat_id, &stream_id, &provider_id, &model);
        self.begin_host_run(&chat_id, &stream_id);
        self.turns.live.insert(
            chat_id.clone(),
            LiveTurn {
                chat_id: chat_id.clone(),
                stream_id: Some(stream_id.clone()),
                provider_id: provider_id.clone(),
                model: model.clone(),
                started_at: self.env.clock.now_ms() as f64,
                ..LiveTurn::default()
            },
        );
        // `desktopChatExecutionOptions(messageTurnId, onTurnAccepted, onTurnSettings)`: the turn id
        // the append was admitted under (`meta.turnId`), which the generation registers under.
        let options = desktop_chat_execution_options(turn_id, Arc::new(|| {}), None);
        let effective_thinking = self.effective_thinking_level(thinking_level.as_deref());
        self.services.subagents.model_policies.register_turn_thinking(&chat_id, effective_thinking.clone());
        let analytics_thinking = effective_thinking.clone();
        let analytics_provider = provider_id.clone();
        let analytics_model = model.clone();
        let analytics_workspace = workspace_id.clone();
        let params = StartTurnParams {
            chat_id: chat_id.clone(),
            provider_id: provider_id.clone(),
            model: model.clone(),
            thinking_level: effective_thinking,
            content: JsString::from(text),
            attachments,
            turn_id: Some(options.turn_id.clone()),
            // The visible user message this input was saved as: its journal marker rides the
            // input append (`appendInput`).
            visible_message_id: Some(message_id.clone()),
            extra: crate::schedule_runtime::with_run_options(&chat_id, extra),
        };
        let injected_failure = self.turns.test_seams.fail_next_generation_start.take();
        let deps = DesktopGenerationStart {
            admission: self.services.admission.clone(),
            lease: std::sync::Mutex::new(lease),
            commands,
            ui: self.services.ui.clone(),
            owner_id: crate::app::DOCUMENT_ID.to_owned(),
            chat_id: chat_id.clone(),
            turn_id: options.turn_id.clone(),
            params,
            extensions: Arc::clone(&self.services.extensions),
            on_turn_accepted: Arc::clone(&options.on_turn_accepted),
            refusal: std::sync::Mutex::default(),
            titles: self.services.titles.get().cloned(),
            stores: Arc::clone(&self.services.stores),
        };
        let start_params = ChatGenerationStartParams {
            chat_id: chat_id.clone(),
            workspace_id: workspace_id.unwrap_or_default(),
            provider_id,
            model,
        };
        // The ordinary desktop stream is registered on the one host Bot pauses drain.
        self.register_legacy_chat_stream(&chat_id, &stream_id);
        // `startGenerationAndMaybeTitle`: a start that never registered the generation settles
        // with no title, and the chat keeps its committed append and shows the error without
        // presenting the committed user message as unsent.
        let started = if injected_failure.is_some() {
            false
        } else {
            block_on_ready(start_generation_and_maybe_title(&deps, &stream_id, &start_params))
        };
        if !started {
            self.settle_legacy_chat_stream(&stream_id);
            if let Some(lease) = deps.take_lease() {
                drop(lease.release());
                drop(lease.settle_async_work(false));
            }
            self.turns.live.remove(&chat_id);
            let error = injected_failure
                .or_else(|| deps.take_refusal())
                .unwrap_or_else(|| "This message turn expired before generation could start.".to_owned());
            self.turns.turn_errors.insert(chat_id, error);
            self.reload_chats();
            return;
        }
        if let Some(origin) = analytics_origin {
            self.report_chat_message_sent(
                &chat_id,
                &analytics_provider,
                &analytics_model,
                analytics_thinking.as_deref(),
                analytics_workspace.as_deref(),
                origin,
            );
        }
        self.reload_chats();
    }

    /// `reportChatMessageSent` at the place the turn started (`onStarted` in TS): the message is
    /// counted after the generation registered, with the ids the turn actually used.
    fn report_chat_message_sent(
        &self,
        chat_id: &str,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
        workspace_id: Option<&str>,
        origin: &'static str,
    ) {
        let in_workspace =
            workspace_id.and_then(|id| self.workspace_of(Some(id))).is_some_and(|workspace| !workspace.no_workspace);
        // The chat's own stored level, as the turn read it (`chatThinkingLevel`), not the level
        // the model resolved for this turn.
        let chat_level = self
            .services
            .chats
            .get_meta(chat_id)
            .ok()
            .flatten()
            .and_then(|meta| meta.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned));
        let slider = crate::hosts::models::agent_slider_value(&self.services.stores);
        let provider = provider_id.to_owned();
        let model_id = model.to_owned();
        let slider_props = slider.map(|slider| {
            aiden_composer_core::agent_slider::analytics_slider_stop(
                &slider,
                &aiden_composer_core::agent_slider::AgentSliderSelection {
                    provider_id: provider,
                    model: model_id,
                    thinking_level: chat_level,
                },
            )
        });
        aiden_analytics::feature_reports::report_chat_message_sent(aiden_analytics::feature_reports::ChatMessageSent {
            provider_id: provider_id.to_owned(),
            model: model.to_owned(),
            thinking_level: thinking_level.map(str::to_owned),
            origin: aiden_analytics::feature_reports::MessageOrigin::Known(origin),
            in_workspace: Box::new(move || in_workspace),
            agent_slider: slider_props
                .map(|props| Box::new(move || props) as Box<dyn FnOnce() -> Option<aiden_json::Object> + Send>),
        });
    }

    /// Starts a generation turn for an already-persisted Quick Chat message, sharing the exact
    /// desktop turn runner (`self.turns.live` and `GenerationService`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_quick_chat_turn(
        &mut self,
        chat_id: &str,
        workspace_id: Option<&str>,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
        text: &str,
        message_id: &str,
    ) -> Result<String, String> {
        let Some(background) = self.services.background.as_ref() else {
            return Err("Aiden is still starting. Try again in a moment.".to_owned());
        };
        let commands = background.commands.clone();
        let generation_busy = background.service.is_busy(chat_id);
        if self.turns.live.contains_key(chat_id) {
            return Err("A reply is already running in this chat.".to_owned());
        }
        if self.services.deleting_chats.is_deleting(chat_id) {
            return Err("This chat is being deleted.".to_owned());
        }
        if self.workspace_changes.chat_moves.is_changing(chat_id) {
            return Err("This chat is changing workspaces. Try again in a moment.".to_owned());
        }
        // `chat:start` for a prompt `chats:createWithFirstMessage`/`appendMessage` already saved:
        // the turn is admitted under the prompt's turn id, and the saved input settles the lease
        // at once (as `start_owed_turn` does). The journal seeds with the history before it, and
        // any saved attachments (including images) are forwarded into `StartTurnParams`.
        let saved_messages = self.read_chat_messages(chat_id)?;
        let attachments: Vec<Attachment> = saved_messages
            .iter()
            .find(|m| m.get("id").and_then(Value::as_str) == Some(message_id))
            .and_then(|m| m.get("attachments"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| serde_json::from_str::<Attachment>(&aiden_json::to_string(v)).ok())
                    .collect()
            })
            .unwrap_or_default();
        let history: Vec<Value> = saved_messages
            .into_iter()
            .take_while(|m| m.get("id").and_then(Value::as_str) != Some(message_id))
            .collect();
        let Some(lease) =
            self.services.admission.try_begin(chat_id, message_id, crate::app::DOCUMENT_ID, generation_busy)
        else {
            return Err("Wait for the previous response to finish saving before sending again.".to_owned());
        };
        let mut lease = LeaseGuard::new(lease);
        lease.settle()?;
        self.finish_post_append_start(
            commands,
            chat_id.to_owned(),
            workspace_id.map(str::to_owned),
            provider_id.to_owned(),
            model.to_owned(),
            thinking_level.map(str::to_owned),
            text,
            attachments,
            message_id.to_owned(),
            message_id.to_owned(),
            history,
            lease.take(),
            // Quick Chat sends through `chat:send` too (`origin: "desktop"`).
            Some("desktop"),
            Object::new(),
        );
        let stream_id = self.turns.live.get(chat_id).and_then(|l| l.stream_id.clone()).unwrap_or_default();
        Ok(stream_id)
    }

    /// Cancels an active turn on `chat_id` (used by Quick Chat's Stop / Discard).
    pub(crate) fn cancel_chat_turn(&mut self, chat_id: &str) {
        self.turns.test_seams.bump_intent(chat_id);
        // Like `stop`, a cancel leaves no lease holding the chat between append and handoff.
        self.services.admission.release_chat(chat_id);
        let Some(live) = self.turns.live.get_mut(chat_id) else {
            return;
        };
        let stream_id = live.stream_id.clone();
        live.stopping = true;
        if let (Some(stream_id), Some(background)) = (stream_id, self.services.background.as_ref()) {
            background.commands.send(AgentCommand::Cancel {
                stream_id,
                owner: owner(),
                origin: aiden_generation_core::contracts::CancelOrigin::UserStop,
            });
        }
    }

    /// Stop (`chat.stop`): stops the open chat's reply, never another chat's.
    pub fn stop(&mut self) {
        let chat_id = self.composer_chat_id();
        // A run this window only follows (a paired phone's turn) stops with host authority: the
        // same cancellation the phone's own Stop reaches (`runs:stopLocal` → `llmClient.cancel`),
        // never this window's owner-checked path.
        let phone_stream = self
            .turns
            .live
            .get(&chat_id)
            .and_then(|live| live.stream_id.clone())
            .filter(|stream_id| self.services.remote.is_phone_stream(stream_id));
        if let Some(stream_id) = phone_stream {
            self.turns.test_seams.bump_intent(&chat_id);
            // `onStop`: queued follow-ups pause whether or not the stop lands.
            crate::turns::queue::pause_for_stop(self, &chat_id);
            if self.services.remote.cancel_phone_stream(&stream_id) {
                if let Some(live) = self.turns.live.get_mut(&chat_id) {
                    live.stopping = true;
                }
                self.composer_snap.stopping = true;
            }
            return;
        }
        self.turns.test_seams.bump_intent(&chat_id);
        // A stop leaves no turn holding the chat: a lease still between its append and its
        // handoff is revoked even before a live stream registers, as TS `releaseChat` does.
        let released_lease = self.services.admission.release_chat(&chat_id);
        let Some(background) = &self.services.background else {
            if released_lease {
                crate::turns::queue::pause_for_stop(self, &chat_id);
            }
            return;
        };
        let Some(live) = self.turns.live.get_mut(&chat_id) else {
            if released_lease {
                crate::turns::queue::pause_for_stop(self, &chat_id);
            }
            return;
        };
        if let Some(stream_id) = &live.stream_id {
            background.commands.send(AgentCommand::Cancel {
                stream_id: stream_id.clone(),
                owner: owner(),
                origin: aiden_generation_core::contracts::CancelOrigin::UserStop,
            });
        }
        let rt_handle = background.runtime.handle().clone();
        live.stopping = true;
        crate::turns::queue::pause_for_stop(self, &chat_id);
        self.composer_snap.stopping = true;
        self.services.child_chats.on_lead_stopped(chat_id, &rt_handle);
    }

    /// The open chat is replying.
    pub fn open_chat_busy(&self) -> bool {
        let chat_id = self.composer_chat_id();
        // TS `isChatBusy`: the admission lease is busy as well as the registered generation.
        self.turns.live.contains_key(&chat_id)
            || self.services.admission.is_admitted(&chat_id)
            || self.services.background.as_ref().is_some_and(|bg| bg.service.is_busy(&chat_id))
    }

    /// Admits mid-flight user input (`steer` or `queue`/`follow_up`) for `chat_id` through
    /// [`aiden_chat_orchestration::ChatRunInputAdmission`]: persists to `ChatStore` first and
    /// enqueues on the live harness with `visible_chat_message_id`, or registers an owed turn if
    /// the run settles before reading it.
    pub fn run_input(
        &mut self,
        chat_id: &str,
        text: &str,
        mode: RunInputMode,
    ) -> Result<ChatRunInputAdmissionResult, RunInputAdmissionError> {
        let input_source = std::mem::take(&mut self.turns.next_input_source);
        let Some(background) = &self.services.background else {
            return Ok(ChatRunInputAdmissionResult::refused(RunInputRejectionReason::RunNotActive, false, None));
        };
        let stream_id = self
            .turns
            .live
            .get(chat_id)
            .and_then(|l| l.stream_id.clone())
            .or_else(|| background.service.stream_id_for_chat(chat_id));
        let Some(stream_id) = stream_id else {
            return Ok(ChatRunInputAdmissionResult::refused(RunInputRejectionReason::RunNotActive, false, None));
        };
        let admission_mode = match mode {
            RunInputMode::Steer => ChatRunInputMode::Steer,
            RunInputMode::FollowUp => ChatRunInputMode::Queue,
        };
        let request = ChatRunInputAdmissionRequest {
            chat_id: Some(chat_id.to_owned()),
            owner_document_id: Some(owner().id),
            input_source: (input_source.as_deref() == Some("voice"))
                .then_some(aiden_chat_orchestration::admission::ChatInputSource::Voice),
            ..ChatRunInputAdmissionRequest::new(stream_id, admission_mode, text)
        };
        let result = background.runtime.block_on(background.service.admit_run_input(request))?;
        if result.committed {
            if mode == RunInputMode::Steer {
                self.services.subagents.notify_parent_steer(chat_id);
            }
            self.reload_chats();
            if self.transcript.chat_id == chat_id {
                self.reload_transcript();
            }
            self.sync();
        }
        Ok(result)
    }

    /// Registers an ordinary chat stream on the one `LegacyChatWorkHost` Bot pauses drain,
    /// wiring its cancel hook to stop the active generation.
    fn register_legacy_chat_stream(&mut self, chat_id: &str, stream_id: &str) {
        let Some(background) = &self.services.background else { return };
        let commands = background.commands.clone();
        let cancel_stream_id = stream_id.to_owned();
        let stream = self.services.bots.runtime.legacy_chat_work.start_stream(stream_id, chat_id);
        stream.on_cancel(Arc::new(move || {
            let _ = commands.send(AgentCommand::Cancel {
                stream_id: cancel_stream_id.clone(),
                owner: owner(),
                origin: CancelOrigin::UserStop,
            });
        }));
        self.turns.legacy_chat_streams.insert(stream_id.to_owned(), stream);
    }

    /// Marks a registered stream and its tools settled, removing it from the shared host.
    fn settle_legacy_chat_stream(&mut self, stream_id: &str) {
        if let Some(stream) = self.turns.legacy_chat_streams.remove(stream_id) {
            stream.settle();
        }
    }

    /// Removes `chat_id`'s `rust-runs/` journal and tool-effect records when deleting a chat.
    ///
    /// The caller holds the [`aiden_chats::deletion::ChatDeletionGate`] for `chat_id` across this
    /// and the chat store removal (`beginChatDeletion`), so no turn is admitted in between.
    pub fn delete_chat_runtime_state(&mut self, chat_id: &str) -> Result<(), String> {
        self.services.bots.telegram.check_chat_may_be_deleted(chat_id)?;
        // TS `beginChatDeletion` releases the chat's turn lease.
        self.services.admission.release_chat(chat_id);
        // NOTE R-hooksgoals: `endChatWorkspaceSession` (SessionEnd hooks) with the deletion.
        crate::chat_hooks::end_chat_session(self, chat_id);
        // NOTE S-final2: `goalTurnHooks().chatDeleted`: its suggestion and goal go.
        self.goals.engine.proposals.dismiss(chat_id);
        self.goals.engine.goal_loop.delete_chat(chat_id);
        self.services.effects.delete_chat(chat_id).map_err(|e| e.to_string())?;
        self.services.sessions.delete_chat(chat_id)?;
        Ok(())
    }

    /// Prunes orphan `rust-runs/` journals and tool-effect operations for chats missing from `ChatStore`
    /// (`reconcileChatScopedStores(chatStore, [piRuntimeEffectStore, piCompactionSessionStore])`).
    pub fn reconcile_runtime_chats(&self) {
        let effects = ScopedEffects(&self.services.effects);
        let sessions = ScopedSessions(&self.services.sessions);
        if let Err(error) =
            aiden_chats::startup::reconcile_chat_scoped_stores(&self.services.chats, &[&effects, &sessions])
        {
            eprintln!("aiden: startup chat reconciliation did not finish: {error}");
        }
    }

    fn start_owed_turn(&mut self, plan: OwedTurnPlan<OwedTurnContext, GenerationCancellationOrigin>) {
        let Some(background) = &self.services.background else { return };
        let chat_id = plan.chat_id.clone();
        if self.turns.live.contains_key(&chat_id) || self.services.deleting_chats.is_deleting(&chat_id) {
            return;
        }
        let commands = background.commands.clone();
        let generation_busy = background.service.is_busy(&chat_id);
        let stream_id = self.env.ids.uuid();
        let request = owed_turn_start_request(&plan, &stream_id);
        let Ok(history) = self.read_chat_messages(&chat_id) else { return };
        let prompt_id = &request.options.screened_prompt.message_id;
        let Some(prompt_msg) = history.iter().find(|m| m.get("id").and_then(Value::as_str) == Some(prompt_id.as_str()))
        else {
            return;
        };
        let prompt_text = prompt_msg.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
        let prior: Vec<Value> = history
            .iter()
            .take_while(|m| m.get("id").and_then(Value::as_str) != Some(prompt_id.as_str()))
            .cloned()
            .collect();
        let workspace_id = match self.services.chats.get_meta(&chat_id) {
            Ok(Some(meta)) => meta.get("workspaceId").and_then(Value::as_str).map(str::to_owned),
            _ => plan.context.workspace_id.clone(),
        };
        // TS `startOwedTurn`: admit the owed turn under its own `owed:<stream>` identity before
        // mutating shared chat runtime state; another turn holding the chat leaves the saved input
        // as history.
        let owner_id = format!("owed:{stream_id}");
        let Some(lease) = self.services.admission.try_begin(&chat_id, &stream_id, &owner_id, generation_busy) else {
            return;
        };
        let mut lease = LeaseGuard::new(lease);
        // The input was saved by run-input admission already (`lease.settleAsyncWork()`).
        if lease.settle().is_err() {
            return;
        }
        // The owed turn's prompt-time sync journals the saved history; no separate seed.
        self.services.sessions.record_visible_history(&chat_id, &prior);
        if let Some(workspace) = self.workspace_of(workspace_id.as_deref()).cloned()
            && let Some(folder) = workspace.folder_path.as_deref().filter(|s| !s.is_empty())
        {
            lock(&self.services.tool_folders).insert(chat_id.clone(), PathBuf::from(folder));
            lock(&self.services.chat_workspaces).insert(chat_id.clone(), (workspace.id.clone(), PathBuf::from(folder)));
        } else {
            lock(&self.services.tool_folders).remove(&chat_id);
            lock(&self.services.chat_workspaces).remove(&chat_id);
        }
        self.turns.turn_errors.remove(&chat_id);
        self.begin_host_run(&chat_id, &stream_id);
        // `owedTurnPrompts`: this run's cards are an owed turn's (answerable from another surface,
        // denied when their lifetime ends).
        self.services.owed_runs.insert(&stream_id);
        self.turns.live.insert(
            chat_id.clone(),
            LiveTurn {
                chat_id: chat_id.clone(),
                stream_id: Some(stream_id.clone()),
                provider_id: request.params.provider_id.clone(),
                model: request.params.model.clone(),
                started_at: self.env.clock.now_ms() as f64,
                ..LiveTurn::default()
            },
        );
        let options = desktop_chat_execution_options(stream_id.clone(), Arc::new(|| {}), None);
        let params = StartTurnParams {
            chat_id: chat_id.clone(),
            provider_id: request.params.provider_id.clone(),
            model: request.params.model.clone(),
            thinking_level: request.params.thinking_level.map(|t| t.as_str().to_owned()),
            content: JsString::from(prompt_text.as_str()),
            attachments: Vec::new(),
            // TS `owedTurnStartRequest` registers the turn under its stream id.
            turn_id: Some(options.turn_id.clone()),
            visible_message_id: Some(prompt_id.clone()),
            // NOTE R-hooksgoals: `options.screenedPrompt`: the saved input was screened by the
            // person's UserPromptSubmit hooks already, so the owed turn keeps that context and
            // never screens it twice.
            extra: aiden_chat_orchestration::service::screened_prompt_extra(
                prompt_id,
                request.options.screened_prompt.context.as_deref(),
            ),
        };
        let deps = DesktopGenerationStart {
            admission: self.services.admission.clone(),
            lease: std::sync::Mutex::new(lease.take()),
            commands: commands.clone(),
            ui: self.services.ui.clone(),
            owner_id,
            chat_id: chat_id.clone(),
            turn_id: options.turn_id.clone(),
            params,
            extensions: Arc::clone(&self.services.extensions),
            on_turn_accepted: Arc::clone(&options.on_turn_accepted),
            refusal: std::sync::Mutex::default(),
            titles: self.services.titles.get().cloned(),
            stores: Arc::clone(&self.services.stores),
        };
        let start_params = ChatGenerationStartParams {
            chat_id: chat_id.clone(),
            workspace_id: workspace_id.or_else(|| request.params.workspace_id.clone()).unwrap_or_default(),
            provider_id: request.params.provider_id.clone(),
            model: request.params.model.clone(),
        };
        self.register_legacy_chat_stream(&chat_id, &stream_id);
        let started = block_on_ready(start_generation_and_maybe_title(&deps, &stream_id, &start_params));
        if !started {
            self.settle_legacy_chat_stream(&stream_id);
            if let Some(lease) = deps.take_lease() {
                drop(lease.release());
                drop(lease.settle_async_work(false));
            }
            self.turns.live.remove(&chat_id);
            return;
        }
        if let Some(stop_origin) = plan.stop_origin {
            let cancel_origin = match stop_origin {
                GenerationCancellationOrigin::UserStop => CancelOrigin::UserStop,
                other => CancelOrigin::Lifecycle(other),
            };
            // The start registered the turn before its first await, so this Stop finds it.
            commands.send(AgentCommand::Cancel { stream_id, owner: owner(), origin: cancel_origin });
        }
        self.reload_chats();
        self.sync();
    }

    /// Sends the approval card's decision to the gate (both local and paired-phone approvals).
    pub fn decide(&mut self, reply: &ApprovalReply) {
        // A `computer-use-access` card's answer (its scope included) goes to the stream's access
        // gate like any other card: the gate saves "chat" and "always" (`access-gate.ts`).
        let decision = match reply.decision {
            Decision::Allow => ApprovalDecision::Allow {
                scope: reply.scope.unwrap_or(aiden_shared::tool_approval_scope::ToolApprovalScope::Once),
            },
            Decision::Deny => ApprovalDecision::Deny,
        };
        let ui = self.services.ui.clone();
        let approval_id = reply.approval_id.clone();
        if self.services.acp_approvals.resolve(&approval_id, decision) {
            self.turns.approval_owners.remove(&approval_id);
            ui.send(crate::app::UiEvent::Turns(Event::Approved { approval_id, settled: true }));
            return;
        }
        let Some(background) = &self.services.background else { return };
        let target_owner = self.turns.approval_owners.remove(&approval_id).unwrap_or_else(owner);
        background.commands.send(AgentCommand::Approve {
            approval_id: reply.approval_id.clone(),
            owner: target_owner,
            decision,
            reply: Box::new(move |settled| {
                ui.send(crate::app::UiEvent::Turns(Event::Approved { approval_id, settled }))
            }),
        });
    }

    /// Leaving a chat mid-approval detaches a local renderer-owned prompt (`detachRenderer`):
    /// settles the gate so it cannot be answered from another view and records an `Unavailable`
    /// Inbox row until the person returns to the chat. Remote (paired-phone) approvals stay live.
    pub(crate) fn detach_local_approval_on_leave(&mut self, chat_id: &str, pending: &PendingApproval) -> bool {
        if let Some(existing) = self.turns.approval_owners.get(&pending.approval_id)
            && existing.kind == aiden_generation_core::contracts::GenerationOwnerKind::Remote
        {
            return false;
        }
        // NOTE G-subui: a started chat's turn runs under its lead chat's audience (`chat:<lead>`),
        // not the desktop renderer — leaving the child chat keeps its pending approval live.
        if self.services.child_chats.runs.is_tracked_active_chat(chat_id) {
            return false;
        }
        // `pendingAttentionRecorder.runDetached(runId)` before the prompts settle: the Inbox keeps
        // the run's waits as Unavailable rows until the chat runs again.
        if let Some(stream_id) = self.turns.live.get(chat_id).and_then(|live| live.stream_id.clone()) {
            self.pending_attention_recorder().run_detached(&stream_id);
        }
        let target_owner = self.turns.approval_owners.remove(&pending.approval_id).unwrap_or_else(owner);
        self.turns.approval_since.remove(chat_id);
        // `detachStream` settles the card synchronously, before a quit can interrupt the run: the
        // saved wait must not survive as a Resume card a crash later offers again.
        self.services.interrupted_waits.forget(&pending.approval_id, None);
        self.services.run_records.resolve_attention(&pending.approval_id);
        crate::dock_badge::record_detached_approval(self, chat_id, pending.summary.clone());
        if let Some(background) = &self.services.background {
            background.commands.send(AgentCommand::Approve {
                approval_id: pending.approval_id.clone(),
                owner: target_owner,
                // `ApprovalOutcome::Detached`: the model is told the card is unavailable while the
                // response continues in the background, not that the person denied it.
                decision: ApprovalDecision::Detached,
                reply: Box::new(|_| {}),
            });
        }
        true
    }

    /// `chats:cancelCompact`: stops the chat's running manual compaction, if any.
    pub fn cancel_manual_compaction(&mut self, chat_id: &str) -> bool {
        let Some(run) = self.turns.compaction_runs.get(chat_id) else { return false };
        run.cancel.cancel();
        true
    }

    /// Runs manual compaction for `chat_id` while holding its queued follow-ups: with the engine
    /// the command names, or the one chosen in Settings.
    pub fn compact_chat(&mut self, chat_id: &str, engine: Option<CompactionEngine>) -> Result<(), String> {
        if self.turns.live.contains_key(chat_id) || self.turns.manual_compacting.contains_key(chat_id) {
            return Err("A reply or compaction is already running in this chat.".to_owned());
        }
        let Some(background) = &self.services.background else {
            return Err("Aiden is still starting. Try again in a moment.".to_owned());
        };
        let lifecycle = Arc::clone(&background.context_lifecycle);
        let handle = background.runtime.handle().clone();
        let meta = self.services.chats.get_meta(chat_id).ok().flatten();
        let model_name = meta.as_ref().and_then(|meta| meta.get("model")).and_then(Value::as_str);
        let model_name = model_name.unwrap_or_default().to_owned();
        crate::turns::queue::hold_for_compaction(self, chat_id);
        self.turns.manual_compacting.insert(chat_id.to_owned(), None);
        let clock = self.env.clock.clone();
        let ui = self.services.ui.clone();
        let chat_owned = chat_id.to_owned();
        let stream_id = format!("compact-{}", self.env.ids.uuid());
        let projector = Arc::new(std::sync::Mutex::new(GenerationTimelineProjector::new(
            stream_id,
            Box::new({
                let ui = ui.clone();
                let chat = chat_owned.clone();
                move |snapshot| {
                    if let Ok(timeline) = aiden_json::from_value_ref::<GenerationTimeline>(snapshot) {
                        ui.send(crate::app::UiEvent::Turns(Event::CompactionTimeline {
                            chat_id: chat.clone(),
                            timeline,
                        }));
                    }
                }
            }),
            Box::new(move || clock.now_ms() as f64),
        )));
        let active_step: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
        let listener: aiden_compaction::CompactionListener = {
            let projector = projector.clone();
            Arc::new(move |event: &CompactionEvent| match event {
                CompactionEvent::Start { .. } => {
                    let id = lock(&projector).compaction_started();
                    *lock(&active_step) = Some(id);
                }
                CompactionEvent::End { compacted, aborted, .. } => {
                    let Some(id) = lock(&active_step).take() else { return };
                    let status = if *aborted {
                        "cancelled"
                    } else if *compacted {
                        "completed"
                    } else {
                        "failed"
                    };
                    lock(&projector).compaction_finished(&id, status, None, false);
                }
            })
        };
        let cancel = CancelSignal::new();
        let held = self.turns.test_seams.hold_compactions;
        self.turns.compaction_runs.insert(chat_id.to_owned(), ManualCompactionRun { engine, cancel: cancel.clone() });
        handle.spawn(async move {
            if held {
                cancel.cancelled().await;
            }
            let owner_id = owner().id;
            let audience = ContextLifecycleAudience::Desktop { owner_id: owner_id.clone() };
            let outcome = if cancel.is_cancelled() {
                Err(CompactChatClosedReason::Cancelled.into())
            } else {
                let run = lifecycle.compact(&chat_owned, &audience, engine, Some(listener));
                tokio::pin!(run);
                // The first poll admits the compaction, so a cancel after it always finds one.
                tokio::select! {
                    biased;
                    outcome = &mut run => outcome,
                    () = cancel.cancelled() => {
                        lifecycle.cancel(&chat_owned, &owner_id);
                        run.await
                    }
                }
            };
            let (result, status) = match outcome {
                Ok(_) => (Ok(true), "completed"),
                Err(closed) => match closed.reason {
                    CompactChatClosedReason::AlreadyCompact => (Ok(false), "completed"),
                    CompactChatClosedReason::Cancelled => (Err(closed_compaction_copy(&closed)), "cancelled"),
                    // A summary request can fail without an error of its own (for example an HTTP
                    // 400); that is a failed compaction and must pause the queue.
                    _ => (Err(closed_compaction_copy(&closed)), "failed"),
                },
            };
            let snapshot = lock(&projector).finish(status, None);
            let timeline = matches!(result, Ok(true)).then_some(snapshot);
            ui.send(crate::app::UiEvent::Turns(Event::Compacted {
                chat_id: chat_owned,
                timeline,
                model: model_name,
                result,
            }));
        });
        self.sync();
        Ok(())
    }

    fn apply_generation(&mut self, event: GenerationEvent) {
        if let GenerationEventBody::Tool { phase: ToolPhase::Result | ToolPhase::Error, tool_name } = &event.body {
            self.tool_may_have_touched_files(&event.stream_id, tool_name);
        }
        let telegram = Arc::clone(&self.services.bots.telegram);
        if telegram.handle_generation_event(self, &event) {
            return;
        }
        if let GenerationEventBody::GuidanceReturned { chat_id, guidance } = &event.body {
            let guidance: Vec<String> = guidance.iter().map(|text| text.as_str().to_owned()).collect();
            self.restore_undelivered_guidance(chat_id, &guidance);
            return;
        }
        let Some(live) =
            self.turns.live.values_mut().find(|l| l.stream_id.as_deref() == Some(event.stream_id.as_str()))
        else {
            return;
        };
        live.received = true;
        let chat_id = live.chat_id.clone();
        let mut unread_guidance = Vec::new();
        if let Some(channel) = event.channel().and_then(StreamChannel::parse)
            && let Some(payload) = event.notification_payload()
        {
            let stream =
                live_reply_stream(&mut self.turns.live_streams, &event.stream_id, &chat_id, self.env.clock.as_ref());
            for stream_event in stream.handle(channel, &payload, &DesktopStreamParser, self.env.clock.as_ref()) {
                match stream_event {
                    StreamEvent::Timeline(tl) => live.set_live_timeline(tl),
                    StreamEvent::RestoreUndeliveredGuidance { guidance, .. } => unread_guidance = guidance,
                    _ => {}
                }
            }
        }
        let mut hook_notice: Option<(String, Option<String>)> = None;
        match event.body {
            GenerationEventBody::Delta { delta, reset } => {
                if reset {
                    live.text.clear();
                    live.reasoning.clear();
                    live.last_text_delta_at = None;
                } else if !delta.as_ref().is_empty() {
                    live.last_text_delta_at = Some(self.env.clock.now_ms() as f64);
                }
                live.text.push_str(delta.as_ref());
                live.retry = None;
            }
            GenerationEventBody::Status { phase, fields } => match phase {
                StatusPhase::Retrying => {
                    live.retry =
                        aiden_transcript_core::model_call_retry::parse_model_call_retry_view(fields.get("retry"));
                }
                StatusPhase::ModelLoading => live.model_loading = true,
                StatusPhase::ModelReady => live.model_loading = false,
                // NOTE R-hooksgoals: `onHookMessages`: one info toast per batch (`hookMessagesNotice`).
                StatusPhase::HookMessages => {
                    let messages = aiden_transcript_core::live_reply::parse_hook_messages(fields.get("messages"));
                    if let Some(notice) = aiden_hooks::hook_messages_notice(&messages) {
                        let mut lines = notice.lines.clone();
                        if notice.more > 0 {
                            lines.push(format!("and {} more", notice.more));
                        }
                        let description = (!lines.is_empty()).then(|| lines.join("\n"));
                        hook_notice = Some((notice.title, description));
                    }
                }
                _ => {}
            },
            GenerationEventBody::ReasoningDelta { delta } => live.reasoning.push_str(delta.as_ref()),
            GenerationEventBody::Timeline { ref timeline } => {
                if let Ok(parsed) = aiden_json::from_value_ref::<GenerationTimeline>(timeline) {
                    live.set_live_timeline(parsed);
                }
            }
            // Both local and paired-phone approvals appear on the desktop (TS `remote:getPendingApproval`
            // + `remote:respondApprovalFromHost`), keyed by their generation owner.
            GenerationEventBody::Approval(prompt) => {
                let mut pending = PendingApproval::new(&prompt.approval_id, &prompt.tool_name, prompt.summary.as_ref());
                pending.scopes = prompt.scopes.clone().unwrap_or_default();
                // NOTE R-hooksgoals: the card's structured details (a hook proposal's facts).
                pending.details = prompt.details.clone();
                // NOTE V7-6: a paired phone's card answers to that host's chat, so it never counts.
                pending.auto_would_judge = prompt.auto_would_judge
                    && event.owner.kind != aiden_generation_core::contracts::GenerationOwnerKind::Remote;
                pending.preview = prompt
                    .preview
                    .as_ref()
                    .or(prompt.details.as_ref())
                    .and_then(aiden_shared::tool_approval_preview::parse_tool_approval_preview);
                // `commandReadingForCall(...)`: the command in plain words, as the card shows it.
                pending.reading = aiden_approvals::card_model::parse_command_reading(prompt.reading.as_ref());
                // `owedTurnPrompts.approvalForChat`: an owed turn's card shows away from any owning
                // window, so it offers Deny only for the tools only that window may allow.
                if self.services.owed_runs.contains(&event.stream_id) {
                    pending.can_allow =
                        aiden_chat_orchestration::owed_turn_approvals::approval_allowable_away_from_owner(
                            &prompt.tool_name,
                        );
                    pending.scopes = aiden_chat_orchestration::owed_turn_approvals::approval_scopes_away_from_owner(
                        &prompt.tool_name,
                        &pending.scopes,
                    );
                }
                self.turns.approval_owners.insert(prompt.approval_id.clone(), event.owner.clone());
                let now = self.env.clock.now_ms() as f64;
                self.turns.approval_since.entry(chat_id.clone()).or_insert(now);
                // `hostRunRegistry.publish("chat:approval")`: the Inbox's live approval row.
                let mut run_payload = Object::new();
                run_payload.insert("approvalId", prompt.approval_id.as_str().into());
                run_payload.insert("summary", prompt.summary.as_str().into());
                run_payload.insert("toolCallId", prompt.tool_call_id.as_str().into());
                run_payload.insert("toolName", prompt.tool_name.as_str().into());
                self.services.run_records.publish(&event.stream_id, "chat:approval", &Value::Object(run_payload));
                // `rememberInterruptedWait`: a quit or crash offers the approval again.
                self.services.interrupted_waits.remember(
                    &chat_id,
                    aiden_chat_orchestration::interrupted_wait::InterruptedWait::Approval {
                        wait_id: prompt.approval_id.clone(),
                        asked_at: now,
                        summary: aiden_chat_orchestration::interrupted_wait::clip_interrupted_wait_summary(
                            prompt.summary.as_ref(),
                        ),
                    },
                );
                self.approvals_of(&chat_id).present(pending, 1);
                self.services.child_chats.runs.set_approval(
                    &chat_id,
                    &event.stream_id,
                    Some(aiden_chat_orchestration::child_chats::run_core::PendingApprovalSummary {
                        tool_name: prompt.tool_name.clone(),
                        summary: prompt.summary.to_string(),
                        expires_at: String::new(),
                    }),
                );
            }
            GenerationEventBody::ApprovalWithdrawn { approval_id, .. } => {
                self.turns.approval_owners.remove(&approval_id);
                // `interruptedWaitSettled`: a withdrawn card is settled, so it is not offered again.
                self.services.interrupted_waits.forget(&approval_id, None);
                self.services.run_records.resolve_attention(&approval_id);
                let approvals = self.approvals_of(&chat_id);
                approvals.withdraw(&approval_id);
                if approvals.pending.is_none() {
                    self.turns.approval_since.remove(&chat_id);
                    self.services.child_chats.runs.set_approval(&chat_id, &event.stream_id, None);
                }
            }
            // NOTE R-git2: `chat:tool` results arm the trailing working-tree refresh
            // (`subscribeGitQuerySync`, at most every five seconds).
            GenerationEventBody::Tool { phase: ToolPhase::Result | ToolPhase::Error, .. } => {
                let now = self.env.clock.now_ms();
                self.git_queries.on_event("chat:tool", None, now);
            }
            GenerationEventBody::Done(mut end) => {
                if end.content.is_none() {
                    end.content = Some(JsString::from(live.text.as_str()));
                }
                self.finish_turn(&chat_id, &end, None);
                self.services.subagents.attach_reference_to_latest_assistant(&chat_id, &event.stream_id);
                // TS run `finally`: `subagentRuntimeRegistry.abortGeneration(streamId)`.
                self.services.subagents.generation_settled(&event.stream_id);
                if self.transcript.chat_id == chat_id {
                    self.reload_transcript();
                }
                // NOTE R-sched-A1: a scheduled run reads its answer here (`finishLlm`).
                crate::schedule_runtime::turn_settled(
                    self,
                    &chat_id,
                    &event.stream_id,
                    crate::schedule_runtime::TurnFinish {
                        content: end.content.as_deref().unwrap_or_default().to_owned(),
                        error: None,
                        cancelled: end.cancelled,
                    },
                );
                self.refresh_workspace_files();
                // NOTE R-git2: `chats:settled` refreshes the chat workspace's working-tree reads.
                crate::git_queries::turn_settled(self, &chat_id);
                crate::turns::queue::turn_finished(self, &chat_id, false, end.cancelled);
                // NOTE S-final2: `goalTurnHooks().runSettled(...)`: the goal looks at the chat.
                self.goal_run_settled(&chat_id, &event.stream_id, end.cancelled, false);
                let child_state = if end.cancelled {
                    aiden_chat_orchestration::child_chats::run_core::StreamState::Cancelled
                } else {
                    aiden_chat_orchestration::child_chats::run_core::StreamState::Done
                };
                self.services.child_chats.runs.set_terminal(&chat_id, &event.stream_id, child_state);
            }
            GenerationEventBody::Error { mut message, mut end } => {
                // `decideGenerationTerminal`: a provider failure after the dispatch spending check
                // refused the retry reports the refusal, and no provider failure is saved.
                if let Some(refusal) = live.dispatch_spending_refusal.clone()
                    && end.provider_failure.is_some()
                {
                    message = refusal;
                    end.provider_failure = None;
                }
                // NOTE R-sched-A1: a scheduled run reads its failure here (`finishLlm`).
                crate::schedule_runtime::turn_settled(
                    self,
                    &chat_id,
                    &event.stream_id,
                    crate::schedule_runtime::TurnFinish {
                        content: end.content.as_deref().unwrap_or_default().to_owned(),
                        error: Some(message.clone()),
                        cancelled: end.cancelled,
                    },
                );
                self.finish_turn(&chat_id, &end, Some(message));
                self.services.subagents.attach_reference_to_latest_assistant(&chat_id, &event.stream_id);
                // TS run `finally`: `subagentRuntimeRegistry.abortGeneration(streamId)`.
                self.services.subagents.generation_settled(&event.stream_id);
                if self.transcript.chat_id == chat_id {
                    self.reload_transcript();
                }
                crate::git_queries::turn_settled(self, &chat_id);
                crate::turns::queue::turn_finished(self, &chat_id, true, end.cancelled);
                // NOTE S-final2: a failed run settles the goal's look too (`failed`).
                self.goal_run_settled(&chat_id, &event.stream_id, end.cancelled, !end.cancelled);
                let child_state = if end.cancelled {
                    aiden_chat_orchestration::child_chats::run_core::StreamState::Cancelled
                } else {
                    aiden_chat_orchestration::child_chats::run_core::StreamState::Error
                };
                self.services.child_chats.runs.set_terminal(&chat_id, &event.stream_id, child_state);
            }
            _ => {}
        }
        if let Some((title, description)) = hook_notice {
            self.toast_now(crate::app::ToastKind::Info, &title, description.as_deref());
        }
        self.restore_undelivered_guidance(&chat_id, &unread_guidance);
    }

    /// Saves the settled reply (`persistAssistant`: model, timeline, `providerFailure`,
    /// `turnStats`; nothing when the run left nothing to show) and shows its error, if any.
    fn finish_turn(
        &mut self,
        chat_id: &str,
        end: &aiden_generation_core::contracts::GenerationEnd,
        error: Option<String>,
    ) {
        let Some(live) = self.turns.live.remove(chat_id) else { return };
        if let Some(stream_id) = &live.stream_id {
            self.turns.live_streams.remove(stream_id);
            // The coordinator settled this turn's questionnaire when the turn ended (answered,
            // cancelled, timed out or aborted): its card must not outlive the turn.
            if self.turns.pending_questions.get(chat_id).is_some_and(|prompt| &prompt.stream_id == stream_id) {
                self.turns.pending_questions.remove(chat_id);
                self.turns.question_since.remove(chat_id);
                if self.open_chat_id() == Some(chat_id) {
                    self.composer.question = aiden_feature_composer::QuestionState::default();
                }
            }
        }
        self.turns.approval_since.remove(chat_id);
        // `hostRunRegistry.publish("chat:done" | "chat:error" | "chat:cancelled")`: the run leaves
        // the Inbox's live rows, and its pending prompts with it.
        if let Some(stream_id) = live.stream_id.as_deref() {
            let channel = if error.is_some() {
                "chat:error"
            } else if end.cancelled {
                "chat:cancelled"
            } else {
                "chat:done"
            };
            self.services.run_records.publish(stream_id, channel, &Value::Object(Object::new()));
            self.services.run_records.settle(stream_id);
            self.services.progress_events.settle(&live.chat_id, stream_id);
        }
        let failure = aiden_shared::provider_failure::parse_provider_failure_v1(end.provider_failure.as_ref());
        let displayed_images = self.services.extensions.take_pending_images(&live.chat_id);
        let presented_ui_visuals = self.services.extensions.take_pending_ui_visuals(&live.chat_id);
        let presented_html_visuals = self.services.extensions.take_pending_html_visuals(&live.chat_id);
        let stream_id = live.stream_id.clone();
        let service = self.services.background.as_ref().map(|background| background.service.clone());
        let mut saved_message_id: Option<String> = None;
        let mut save_failed = false;
        if aiden_chat_orchestration::reply::should_save_reply(end)
            || !displayed_images.is_empty()
            || !presented_ui_visuals.is_empty()
            || !presented_html_visuals.is_empty()
        {
            let message_id = self.env.ids.uuid();
            let mut message = aiden_chat_orchestration::reply::assistant_reply(
                &message_id,
                end,
                Some(live.model.as_str()),
                self.now() as f64,
            );
            let public_tool_call_ids = end.public_tool_call_ids.as_ref().and_then(Value::as_object).cloned();
            if !displayed_images.is_empty()
                && let Some(object) = message.as_object_mut()
            {
                let attachments: Vec<Value> =
                    displayed_images.iter().map(|image| image.artifact.attachment.to_value()).collect();
                object.insert("attachments", Value::Array(attachments));
                // `imageAttachmentPlacements`: each shown image's producing call, keyed by the
                // renderer-safe public `call-N` id the run's timeline gave that raw call.
                let presented: Vec<aiden_chats::PresentedImage> = displayed_images
                    .iter()
                    .map(|image| aiden_chats::PresentedImage {
                        attachment_id: image.artifact.attachment.id.clone(),
                        tool: image.tool.clone(),
                        tool_call_id: image.tool_call_id.clone(),
                    })
                    .collect();
                if let Some(placements) =
                    public_tool_call_ids.as_ref().and_then(|ids| aiden_chats::present_image_placements(&presented, ids))
                {
                    object.insert("imagePlacements", Value::Array(placements));
                }
            }
            if !presented_ui_visuals.is_empty()
                && let Some(object) = message.as_object_mut()
            {
                let mut ui_arr = Vec::with_capacity(presented_ui_visuals.len());
                for item in &presented_ui_visuals {
                    let mut visual = item.visual.clone();
                    if let Some(pub_id) =
                        public_tool_call_ids.as_ref().and_then(|m| m.get(&item.tool_call_id)).and_then(Value::as_str)
                    {
                        visual.tool_call_id = Some(pub_id.to_owned());
                    } else if visual.tool_call_id.is_none() {
                        visual.tool_call_id = Some(item.tool_call_id.clone());
                    }
                    ui_arr.push(visual.to_aiden_value());
                }
                object.insert("uiVisuals", Value::Array(ui_arr));
            }
            if !presented_html_visuals.is_empty()
                && let Some(object) = message.as_object_mut()
            {
                let mut html_arr = Vec::with_capacity(presented_html_visuals.len());
                let mut place_arr = Vec::with_capacity(presented_html_visuals.len());
                for item in &presented_html_visuals {
                    html_arr.push(item.artifact.to_value());
                    let call_id = public_tool_call_ids
                        .as_ref()
                        .and_then(|m| m.get(&item.tool_call_id))
                        .and_then(Value::as_str)
                        .unwrap_or(&item.tool_call_id);
                    let mut p = Object::new();
                    p.insert("mediaId", Value::String(item.artifact.media_id.clone().into()));
                    p.insert("toolCallId", Value::String(call_id.to_owned().into()));
                    if item.layout == "wide" {
                        p.insert("layout", Value::String("wide".into()));
                    }
                    place_arr.push(Value::Object(p));
                }
                object.insert("htmlArtifacts", Value::Array(html_arr));
                object.insert("htmlArtifactPlacements", Value::Array(place_arr));
            }
            match self.services.chats.append_message(&live.chat_id, &message, AppendMeta::default()) {
                Ok(_) => {
                    // `turnLease.commit(persisted.messageId)`: the persisted assistant is marked
                    // in the journal (or reconciled after a journal batch failure) once the chat
                    // write landed.
                    let marked =
                        self.services.sessions.mark_visible_message(&live.chat_id, &message_id).unwrap_or(false);
                    if let (Some(service), Some(stream_id)) = (&service, stream_id.as_deref()) {
                        service.commit_visible_turn(stream_id, &message_id, marked);
                    }
                    saved_message_id = Some(message_id.clone());
                    if !displayed_images.is_empty() {
                        let ids: Vec<String> =
                            displayed_images.iter().map(|image| image.artifact.attachment.id.clone()).collect();
                        if let Err(error) = self.services.display_image_artifacts.remove(&live.chat_id, &ids) {
                            eprintln!("aiden: could not clear committed display-image artifacts: {error}");
                        }
                    }
                    if !presented_html_visuals.is_empty() {
                        let media_ids: Vec<&str> =
                            presented_html_visuals.iter().map(|item| item.artifact.media_id.as_str()).collect();
                        if let Err(error) =
                            self.services.extensions.generative_ui_artifacts().commit(&live.chat_id, &media_ids)
                        {
                            // TS `logger.warn("pi", "Could not commit HTML artifacts …")`; never fails the reply.
                            eprintln!("aiden: could not commit HTML artifacts: {error}");
                        }
                    }
                    // `visualSnapshots.enqueue`: phones get an image of each visual, drawn offscreen
                    // after the reply is saved (turns/visual_snapshots.rs).
                    // NOTE(S-final3): the reply's images go with it, so a snapshot draws `<Image>`.
                    let message_images: Vec<aiden_genui_core::snapshot_core::SnapshotAttachment> = displayed_images
                        .iter()
                        .map(|image| {
                            let a = &image.artifact.attachment;
                            aiden_genui_core::snapshot_core::SnapshotAttachment {
                                id: a.id.clone(),
                                name: a.name.clone(),
                                mime_type: a.mime_type.clone(),
                                kind: "image".to_owned(),
                                size: a.size,
                                data: Some(a.data.clone()),
                            }
                        })
                        .collect();
                    self.services.extensions.enqueue_visual_snapshots(
                        &live.chat_id,
                        &message_id,
                        &presented_ui_visuals,
                        &presented_html_visuals,
                        &message_images,
                    );
                    // Design Mode: auto-place turn HTML visuals & workspace images onto the chat's
                    // design canvas page when design mode is active (never fails the reply).
                    let chat_design_on = self.services.design.is_chat_design_mode_on(&live.chat_id)
                        || self
                            .services
                            .chats
                            .get_meta(&live.chat_id)
                            .ok()
                            .flatten()
                            .is_some_and(|m| m.get("designMode") == Some(&Value::Bool(true)));
                    if self.services.design.design_mode_enabled() && chat_design_on {
                        let design = Arc::clone(&self.services.design);
                        let cid = live.chat_id.clone();
                        let view_state = self.design_pane.mode_store.design_canvas_view_for(&cid);
                        let pages = design.turn_pages(&cid, view_state);
                        if !presented_html_visuals.is_empty() {
                            let canvas_artifacts: Vec<
                                aiden_design_canvas::canvas_tools::artifact_frames::CanvasArtifact,
                            > = presented_html_visuals
                                .iter()
                                .map(|item| aiden_design_canvas::canvas_tools::artifact_frames::CanvasArtifact {
                                    media_id: item.artifact.media_id.clone(),
                                    title: item.artifact.title.clone(),
                                })
                                .collect();
                            let d_art = Arc::clone(&design);
                            let cid_art = cid.clone();
                            let pages_art = pages.clone();
                            design.spawn(async move {
                                drop(
                                    crate::design::place_turn_artifacts(
                                        &d_art,
                                        &cid_art,
                                        &pages_art,
                                        &canvas_artifacts,
                                    )
                                    .await,
                                );
                            });
                        }
                        if !displayed_images.is_empty()
                            && let Some(ws_root) = lock(&self.services.tool_folders).get(&live.chat_id).cloned()
                        {
                            let mut canvas_images = Vec::new();
                            for img in &displayed_images {
                                let rel = img.artifact.attachment.name.trim();
                                if rel.is_empty() || rel.starts_with('/') || rel.contains("..") {
                                    continue;
                                }
                                let candidate = ws_root.join(rel);
                                if candidate.is_file()
                                    && let Ok((w, h)) = image::image_dimensions(&candidate)
                                    && w > 0
                                    && h > 0
                                {
                                    canvas_images.push(
                                        aiden_design_canvas::canvas_tools::artifact_frames::CanvasImage {
                                            path: rel.to_owned(),
                                            width: f64::from(w),
                                            height: f64::from(h),
                                        },
                                    );
                                }
                            }
                            if !canvas_images.is_empty() {
                                let d_img = Arc::clone(&design);
                                design.spawn(async move {
                                    drop(crate::design::place_turn_images(&d_img, &cid, &pages, &canvas_images).await);
                                });
                            }
                        }
                    }
                }
                Err(e) => {
                    save_failed = true;
                    self.toast_error_now("The reply could not be saved.", Some(&e.to_string()));
                }
            }
        }
        if saved_message_id.is_none()
            && let (Some(service), Some(stream_id)) = (&service, stream_id.as_deref())
        {
            // `turnLease.rollback()`: nothing visible was saved (`reconcileDurableEvidenceAfterRollback`
            // keeps a failed save's tool evidence). The next prompt's sync re-adds the person's prompt.
            service.rollback_visible_turn(stream_id, save_failed);
        }
        let analytics = Arc::clone(&self.services.analytics);
        let delivered = saved_message_id.is_some() && error.is_none() && !end.cancelled;
        self.services.design.settle_design_md_turn(chat_id, delivered, move || {
            let mut props = Object::new();
            props.insert("source", "app".into());
            analytics.track_raw("design_md_drafted", Some(&props));
        });
        // The turn settled: the chat holds no append-to-generation lease any more. Released only
        // after the visible-turn lease committed or rolled back, so a paired phone's turn on this
        // chat (admitted on another thread) can never start between the two and roll back the
        // reply this window just saved (TS keeps the chat active through `finalizePiTurnPersistence`).
        self.services.admission.release_chat(chat_id);
        // A persisted provider failure replaces the transient stream error.
        match error.filter(|_| failure.is_none()) {
            Some(error) => {
                self.turns.turn_errors.insert(chat_id.to_owned(), error);
            }
            None => {
                self.turns.turn_errors.remove(chat_id);
            }
        }
        let approvals = self.approvals_of(chat_id);
        if approvals.pending.is_some() {
            *approvals = ApprovalsState::default();
        }
        if let Some(stream_id) = live.stream_id.as_deref() {
            self.settle_legacy_chat_stream(stream_id);
        }
        self.reload_chats();
        if self.transcript.chat_id == chat_id {
            self.reload_transcript();
        }
    }

    /// TS `persistGenerationInitializationTerminal` (llm-client.ts's `escape.settle`) for a start
    /// that failed after the user message was saved and before the managed loop ran: the empty
    /// failed assistant message and its timeline go into `chats/<id>.json` once. Busy, limit and
    /// ownership refusals never began an initialization, so they write nothing.
    fn persist_initialization_failure(&self, chat_id: &str, error: &AgentCommandError) -> bool {
        if !matches!(error, AgentCommandError::Failed(_)) {
            return false;
        }
        let Some(live) = self.turns.live.get(chat_id) else { return false };
        let Some(stream_id) = live.stream_id.clone() else { return false };
        let provider_id = live.provider_id.clone();
        let model = live.model.clone();
        let Some(background) = &self.services.background else { return false };
        let Some(meta) = self.services.chats.get_meta(chat_id).ok().flatten() else { return false };
        let workspace_id = meta.get("workspaceId").and_then(Value::as_str).map(str::to_owned);
        let store: Arc<dyn InitializationTerminalChatStore> = self.services.chats.clone();
        let clock = self.env.clock.clone();
        let chat = chat_id.to_owned();
        let mut state = GenerationInitializationTerminalState::default();
        let (status, cancellation_origin) = if live.stopping {
            (InitializationTerminalStatus::Cancelled, Some(GenerationCancellationOrigin::UserStop))
        } else {
            (InitializationTerminalStatus::Failed, None)
        };
        let outcome = background.runtime.block_on(persist_generation_initialization_terminal(
            PersistInitializationTerminalOptions {
                state: &mut state,
                has_authoritative_chat: true,
                workspace_id,
                stream_id,
                provider_id,
                model,
                status,
                cancellation_origin,
                // The caller still holds the stream's live turn: this start owns the chat until
                // the terminal write lands, as TS's `isCurrent` registration check does.
                is_current: Arc::new(|| true),
                append: chat_store_initialization_terminal_append(store, chat_id, None),
                on_unknown_outcome: Box::new(move |error| {
                    eprintln!("aiden: could not persist the initialization outcome for {chat}: {error}")
                }),
                now_ms: Arc::new(move || clock.now_ms() as f64),
            },
        ));
        outcome
            == aiden_chat_orchestration::generation::initialization_terminal::InitializationTerminalOutcome::Persisted
    }
}

/// `spending.refusal` (llm-client.ts): what a chat over its spending limit says instead of a reply.
pub fn spending_refusal(view: &aiden_generation_core::contracts::SpendingStatusView) -> String {
    use aiden_limits::spending_core::{SpendingBlock, SpendingBlockKind, spending_block_message};
    let kind = match view.owner {
        aiden_generation_core::contracts::UsageOwner::Chat(_) => SpendingBlockKind::Chat,
        aiden_generation_core::contracts::UsageOwner::Bot(_) => SpendingBlockKind::BotMonth,
    };
    let block = SpendingBlock { kind, allowed_usd: view.limit_usd + view.extra_usd, spent_usd: view.spent_usd };
    spending_block_message(&block, None)
}

/// A turn refused with a usage-limit notice (another `LimitsPort` may still return one; the
/// desktop admission waits instead). Says what TS says when it gives up:
/// `${providerLabel} is at its usage limit.`, with the reset time when known.
fn usage_limit_refusal(wait: &aiden_generation_core::contracts::UsageLimitWaitView, now: i64) -> String {
    let at = wait
        .reset_at
        .filter(|reset| *reset > now as f64)
        .map(|reset| {
            let time = aiden_limits::usage_limits::format_usage_limit_time(
                reset as i64,
                now,
                &crate::turns::limits::IanaLocalZone::system(),
            );
            format!(" It resets {time}.")
        })
        .unwrap_or_default();
    format!("{} is at its usage limit.{at}", wait.provider_label)
}

/// Applies one background turn event.
pub fn apply_event(s: &mut App, event: Event) {
    match event {
        Event::Started { chat_id, stream_id, result } => {
            if let Err(error) = result {
                if s.turns.live.get(&chat_id).and_then(|live| live.stream_id.as_deref()) != Some(stream_id.as_str()) {
                    return;
                }
                // A failed initialization writes its terminal assistant message before the turn
                // leaves the live map (TS `escape.settle` -> `persistInitializationTerminal`).
                let persisted = s.persist_initialization_failure(&chat_id, &error);
                s.settle_legacy_chat_stream(&stream_id);
                s.turns.live.remove(&chat_id);
                s.turns.live_streams.remove(&stream_id);
                let message = match error {
                    AgentCommandError::Busy => "A reply is already running in this chat.".to_owned(),
                    AgentCommandError::Limited(LimitNotice::Spending(view)) => spending_refusal(&view),
                    AgentCommandError::Limited(LimitNotice::UsageLimit(wait)) => usage_limit_refusal(&wait, s.now()),
                    AgentCommandError::NotOwner => "This reply belongs to another window.".to_owned(),
                    AgentCommandError::Failed(m) => m,
                };
                s.turns.turn_errors.insert(chat_id.clone(), message);
                if persisted {
                    s.reload_chats();
                    if s.transcript.chat_id == chat_id {
                        s.reload_transcript();
                    }
                }
                s.sync();
            }
        }
        Event::Approved { approval_id, settled } => {
            // The gate settled the card (the person answered, or another responder won): either
            // way `interruptedWaitSettled` drops its saved wait and the run no longer waits on it.
            s.services.interrupted_waits.forget(&approval_id, None);
            s.services.run_records.resolve_attention(&approval_id);
            if settled {
                s.note_workspace_allow(&approval_id);
            }
            let result = if settled { Ok(()) } else { Err("This approval is no longer waiting.".to_owned()) };
            let holds = |state: &ApprovalsState| state.pending.as_ref().is_some_and(|p| p.approval_id == approval_id);
            if holds(&s.approvals) || s.approvals_by_chat.values().all(|state| !holds(state)) {
                s.approvals.settle(&approval_id, result);
            } else if let Some(state) = s.approvals_by_chat.values_mut().find(|state| holds(state)) {
                state.settle(&approval_id, result);
            }
        }
        Event::Generation(event) => s.apply_generation(*event),
        Event::StartOwed(plan) => s.start_owed_turn(*plan),
        Event::CompactionTimeline { chat_id, timeline } => {
            s.turns.manual_compacting.insert(chat_id, Some(timeline));
        }
        Event::Compacted { chat_id, timeline, model, result } => {
            s.turns.manual_compacting.remove(&chat_id);
            // Any compaction answers a lapsed cache window, so it is not offered again.
            s.settle_expired_cache(&chat_id);
            let automatic = s.expired_cache.take_automatic_run(&chat_id);
            let cancelled = s.turns.compaction_runs.remove(&chat_id).is_some_and(|run| run.cancel.is_cancelled());
            if let Some(actions) = s.transcript.failure_actions.as_mut()
                && actions.busy
            {
                actions.busy = false;
                s.bump_transcript_find_rev();
            }
            match result {
                Ok(true) => {
                    if let Some(tl) = timeline {
                        let id = s.env.ids.uuid();
                        let msg = aiden_json::json!({
                            "id": id,
                            "role": "assistant",
                            "content": "",
                            "model": model,
                            "timeline": tl,
                            "createdAt": s.now() as f64,
                        });
                        if s.services.chats.append_message(&chat_id, &msg, AppendMeta::default()).is_ok() {
                            // The compacted card is UI-only: TS `/compact` saves no visible
                            // assistant, and this one carries no model text. Its marker keeps the
                            // prompt-time sync from journaling an empty assistant for it.
                            s.services.sessions.mark_visible_message(&chat_id, &id).ok();
                        }
                    }
                    crate::turns::queue::release_compaction_hold(s, &chat_id, Some(&CompactionHoldOutcome::Compacted));
                    s.reload_chats();
                    if s.transcript.chat_id == chat_id {
                        s.reload_transcript();
                    }
                }
                // A compaction that was already saved when Cancel was pressed stays.
                _ if cancelled => {
                    crate::turns::queue::release_compaction_hold(
                        s,
                        &chat_id,
                        Some(&CompactionHoldOutcome::NotCompacted { reason: "cancelled".to_owned() }),
                    );
                    // A compaction the person didn't ask for stays quiet unless it failed.
                    if !automatic {
                        s.toast_now(ToastKind::Normal, "Compaction was cancelled.", None);
                    }
                }
                Ok(false) => {
                    crate::turns::queue::release_compaction_hold(
                        s,
                        &chat_id,
                        Some(&CompactionHoldOutcome::NotCompacted { reason: "already_compact".to_owned() }),
                    );
                    if !automatic {
                        s.toast_now(ToastKind::Normal, "This conversation is already compact.", None);
                    }
                }
                Err(error) => {
                    crate::turns::queue::release_compaction_hold(
                        s,
                        &chat_id,
                        Some(&CompactionHoldOutcome::NotCompacted { reason: "compaction_failed".to_owned() }),
                    );
                    s.toast_error_now("Could not compact conversation.", Some(&error));
                }
            }
        }
        Event::GoalChecksChanged => s.sync(),
        Event::Goal(event) => crate::turns::goal_engine::handle(s, event),
        Event::QuestionAsked { chat_id, prompt } => {
            if s.open_chat_id() == Some(chat_id.as_str()) {
                s.composer.question = aiden_feature_composer::QuestionState::for_prompt(&prompt);
            }
            let now = s.now() as f64;
            s.turns.question_since.entry(chat_id.clone()).or_insert(now);
            s.turns.pending_questions.insert(chat_id, *prompt);
            s.sync();
        }
        Event::RemoteQuestionChanged { chat_id, prompt_id } => {
            // `chat-pane.tsx`: a phone's pending question shows in the window too (`source:
            // "remote"`); once the phone, the window or an expiry settles it, the card goes.
            match s.services.extensions.remote_pending_question(&chat_id) {
                Some(prompt) => {
                    if s.open_chat_id() == Some(chat_id.as_str())
                        && s.turns.pending_questions.get(&chat_id).is_none_or(|p| p.prompt_id != prompt.prompt_id)
                    {
                        s.composer.question = aiden_feature_composer::QuestionState::for_prompt(&prompt);
                    }
                    let now = s.now() as f64;
                    s.turns.question_since.entry(chat_id.clone()).or_insert(now);
                    s.turns.pending_questions.insert(chat_id, prompt);
                }
                None => {
                    if s.turns.pending_questions.get(&chat_id).is_some_and(|p| p.prompt_id == prompt_id) {
                        s.turns.pending_questions.remove(&chat_id);
                        s.turns.question_since.remove(&chat_id);
                    }
                }
            }
            s.sync();
        }
        Event::TodoUpdated { chat_id, state, snapshot } => {
            s.services.extensions.record_todo_state(&chat_id, *state);
            s.turns.todos.insert(chat_id, *snapshot);
            s.sync();
        }
        Event::ImageArtifactPresented { chat_id, artifact } => {
            if let Some(live) = s.turns.live.get_mut(&chat_id)
                && let Ok(attachment) = aiden_json::from_value::<Attachment>(artifact.attachment.to_value())
                && !live.displayed_images.iter().any(|existing| existing.id == attachment.id)
            {
                live.displayed_images.push(attachment);
            }
            s.sync();
        }
        Event::AgentsInstructionNotices { chat_id, notices } => {
            let fresh = s.turns.agents_notices.update(&chat_id, &notices);
            for notice in fresh {
                let message = aiden_extensions::agents_instructions_notice::agents_instruction_notice_message(&notice);
                s.toast_now(ToastKind::Normal, &message, None);
            }
        }
        Event::BtwEvent(event) => {
            btw::apply_btw_event(s, *event);
        }
        Event::BtwStartSettled { chat_id, token, result } => {
            btw::apply_btw_start_settled(s, &chat_id, token, result);
        }
        Event::UsageLimitWaiting { chat_id, wait } => {
            if let Some(live) = s.turns.live.get_mut(&chat_id) {
                live.usage_limit_wait = Some(wait);
                s.sync();
            }
        }
        Event::UsageLimitCleared { chat_id } => {
            if let Some(live) = s.turns.live.get_mut(&chat_id) {
                live.usage_limit_wait = None;
                s.sync();
            }
        }
        Event::UsageLimitSpendingRefused { chat_id, spending } => {
            let refusal = spending_refusal(&spending);
            if let Some(live) = s.turns.live.get_mut(&chat_id) {
                live.usage_limit_wait = None;
                live.dispatch_spending_refusal = Some(refusal.clone());
            }
            s.turns.turn_errors.insert(chat_id, refusal);
            s.sync();
        }
    }
}

/// One stored message for the transcript, normalized on read as the TS store's `readChat` does
/// (`parseStoredMessageFields`, `parseStoredAssistantProtocol`): an invalid attachment list or
/// timeline is dropped on its own and the message stays. As a backstop, a message the typed model
/// still rejects keeps its id, role, text and time rather than disappearing.
pub fn stored_message(raw: &Value) -> Option<ChatMessage> {
    if let Ok(message) = aiden_json::from_value::<ChatMessage>(raw.clone()) {
        return Some(message);
    }
    let mut object = raw.as_object()?.clone();
    match aiden_chats::message_fields::safe_stored_attachments(object.get("attachments")) {
        Some(list) => {
            object.insert("attachments", Value::Array(list));
        }
        None => {
            object.remove("attachments");
        }
    }
    let content_len = object.get("content").and_then(Value::as_str).map(|c| c.encode_utf16().count() as f64);
    let reasoning_len = object.get("reasoning").and_then(Value::as_str).map(|c| c.encode_utf16().count() as f64);
    let timeline = object.get("timeline").and_then(|t| {
        aiden_generation_core::timeline::parse_generation_timeline_value(
            t,
            content_len,
            reasoning_len,
            &aiden_generation_core::recaps::InstalledRecaps,
        )
    });
    match timeline {
        Some(t) => {
            object.insert("timeline", t);
        }
        None => {
            object.remove("timeline");
        }
    }
    if let Ok(message) = aiden_json::from_value::<ChatMessage>(Value::Object(object.clone())) {
        return Some(message);
    }
    let mut minimal = aiden_json::Object::new();
    for key in ["id", "role", "content", "createdAt", "reasoning"] {
        if let Some(v) = object.get(key) {
            minimal.insert(key, v.clone());
        }
    }
    aiden_json::from_value::<ChatMessage>(Value::Object(minimal)).ok()
}

/// `memoryMetadataForChat`'s input: the chat's visible messages and their labels.
fn memory_chat_from_value(chat_id: &str, chat: &Value) -> aiden_memory::MemoryChat {
    let string = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let number = |value: &Value, key: &str| value.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let messages = chat
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|message| aiden_memory::MemoryChatMessage {
            id: string(message, "id").unwrap_or_default(),
            role: string(message, "role").unwrap_or_default(),
            content: string(message, "content").unwrap_or_default(),
            created_at: number(message, "createdAt") as i64,
            attachments: message
                .get("attachments")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|attachment| aiden_memory::MemoryAttachment {
                    id: string(attachment, "id").unwrap_or_default(),
                    name: string(attachment, "name").unwrap_or_default(),
                    mime_type: string(attachment, "mimeType").unwrap_or_default(),
                    size: number(attachment, "size"),
                })
                .collect(),
            ui_visuals: message
                .get("uiVisuals")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|visual| aiden_memory::MemoryVisual {
                    id: string(visual, "id").unwrap_or_default(),
                    title: string(visual, "title").unwrap_or_default(),
                    fallback_text: string(visual, "fallbackText").unwrap_or_default(),
                })
                .collect(),
            html_artifacts: message
                .get("htmlArtifacts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|artifact| aiden_memory::MemoryArtifact {
                    id: string(artifact, "id").unwrap_or_default(),
                    title: string(artifact, "title").unwrap_or_default(),
                    mime_type: string(artifact, "mimeType").unwrap_or_default(),
                    size: number(artifact, "size"),
                })
                .collect(),
        })
        .collect();
    aiden_memory::MemoryChat { id: chat_id.to_owned(), messages }
}

/// `piRuntimeEffectStore` as a [`aiden_chats::startup::ChatScopedStore`].
struct ScopedEffects<'a>(&'a aiden_agent_runtime::effects::EffectStore);

impl aiden_chats::startup::ChatScopedStore for ScopedEffects<'_> {
    fn reconcile_chats(&self, valid_chat_ids: &BTreeSet<String>) -> Result<(), String> {
        self.0.reconcile_chats(valid_chat_ids).map_err(|error| error.to_string())
    }
}

/// `piCompactionSessionStore` as a [`aiden_chats::startup::ChatScopedStore`].
struct ScopedSessions<'a>(&'a generation::Sessions);

impl aiden_chats::startup::ChatScopedStore for ScopedSessions<'_> {
    fn reconcile_chats(&self, valid_chat_ids: &BTreeSet<String>) -> Result<(), String> {
        self.0.reconcile_chats(valid_chat_ids)
    }
}

/// The poll's owed-turn card lifetime check ([`App::expire_owed_turn_cards`]).
pub(crate) fn tick_owed_turn_card_lifetime(s: &mut App, tx: &mut rune::Tx) -> bool {
    s.expire_owed_turn_cards(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{AppPaths, LaunchEnv};
    use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
    use aiden_core::{FakeClock, Platform, SequentialIds};
    use aiden_fake_provider::FakeProvider;

    fn test_app_with_provider(provider: &FakeProvider) -> (App, tempfile::TempDir) {
        test_app_prepared(provider, |_| {})
    }

    /// The same app, with `prepare` run before its services start.
    pub(super) fn test_app_prepared(
        provider: &FakeProvider,
        prepare: impl FnOnce(&mut App),
    ) -> (App, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            user_data: dir.path().join("userData"),
            config_dir: dir.path().join("aiden"),
            home: dir.path().join("home"),
        };
        std::fs::create_dir_all(&paths.user_data).unwrap();
        std::fs::create_dir_all(paths.user_data.join("chats")).unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::create_dir_all(&paths.home).unwrap();
        crate::launch::bootstrap(&paths).unwrap();
        let clock = Arc::new(FakeClock::new(1_767_225_600_000));
        let ids = Arc::new(SequentialIds::new(1, 1));
        let stores = PortableConfigStores::new(
            ConfigRoots {
                portable: paths.config_dir.clone(),
                user_data: paths.user_data.clone(),
                home: paths.home.clone(),
            },
            StoreHooks::default(),
        );
        assert_eq!(stores.ensure_migrated(), aiden_config::Migration::Complete);
        let mut settings_patch = Object::new();
        settings_patch.insert("onboardingCompleted", Value::Bool(true));
        stores.patch_settings(settings_patch).unwrap();
        stores
            .portable
            .mutate(|doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert(
                        "providers",
                        aiden_json::json!([{
                            "id": "fake-lm",
                            "kind": "openai",
                            "label": "Fake LM",
                            "baseUrl": provider.base_url(),
                            "needsKey": false,
                            "isPreset": false,
                            "isBuiltin": false,
                            "deployment": "local"
                        }]),
                    );
                }
                Ok(())
            })
            .unwrap();
        stores
            .model_cache
            .mutate(|doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert(
                        "byProvider",
                        aiden_json::json!({
                            "fake-lm": { "models": ["fake-model"] }
                        }),
                    );
                }
                Ok(())
            })
            .unwrap();
        stores
            .local
            .mutate(|doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("selectedProviderId", Value::from("fake-lm"));
                    obj.insert("selectedModel", Value::from("fake-model"));
                }
                Ok(())
            })
            .unwrap();
        let env = LaunchEnv {
            platform: Platform::current(),
            env_snapshot: aiden_core::EnvSnapshot::default(),
            clock,
            ids,
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.1.0".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        // Never the real Keychain / Secret Service in tests.
        crate::providers::services::install_memory_keyring_for_test();
        let mut app = App::new(paths, env);
        prepare(&mut app);
        app.start(Arc::new(|| {}));
        (app, dir)
    }

    #[test]
    fn manual_compaction_holds_queue_and_pauses_on_failure() {
        let provider = FakeProvider::start().expect("fake provider");
        let (mut app, _dir) = test_app_with_provider(&provider);
        let chat_id = "chat-compact-q".to_owned();
        app.services
            .chats
            .create(NewChat {
                id: Some(chat_id.clone()),
                provider_id: Some("fake-lm".to_owned()),
                model: Some("fake-model".to_owned()),
                ..NewChat::default()
            })
            .unwrap();
        let now = app.now() as f64;
        for (i, text) in [(1, "u1 ".to_owned() + &"a".repeat(3_500)), (2, "a1".to_owned())].into_iter() {
            let role = if i == 1 { "user" } else { "assistant" };
            app.services
                .chats
                .append_message(
                    &chat_id,
                    &aiden_json::json!({ "id": format!("m-{i}"), "role": role, "content": text, "createdAt": now + f64::from(i) }),
                    AppendMeta::default(),
                )
                .unwrap();
        }
        // Enqueue follow-up behind manual compaction.
        crate::turns::queue::queue_row(
            &mut app,
            &chat_id,
            aiden_composer_core::queue::QueuedChatMessage::text("q-1", "queued behind compact"),
        )
        .unwrap();
        // Force failure on summary model by pointing chat at an unconfigured model id first.
        app.turns.manual_compacting.insert(chat_id.clone(), None);
        crate::turns::queue::hold_for_compaction(&mut app, &chat_id);
        apply_event(
            &mut app,
            Event::Compacted {
                chat_id: chat_id.clone(),
                timeline: None,
                model: "fake-model".to_owned(),
                result: Err("summary unavailable".to_owned()),
            },
        );
        // Failed compaction pauses the queue and preserves the queued item instead of dropping it.
        assert_eq!(app.queue.rows(&chat_id).len(), 1);
        assert!(crate::turns::queue::paused(&mut app, &chat_id));
        assert!(!app.turns.manual_compacting.contains_key(&chat_id));

        // Now test successful compaction releasing hold cleanly.
        crate::turns::queue::resume(&mut app, &chat_id);
        crate::turns::queue::hold_for_compaction(&mut app, &chat_id);
        let mut projector = GenerationTimelineProjector::new("compact-1", Box::new(|_| {}), Box::new(|| 1.0));
        let step_id = projector.compaction_started();
        projector.compaction_finished(&step_id, "completed", None, false);
        let tl = projector.finish("completed", None);
        apply_event(
            &mut app,
            Event::Compacted {
                chat_id: chat_id.clone(),
                timeline: Some(tl),
                model: "fake-model".to_owned(),
                result: Ok(true),
            },
        );
        assert!(!crate::turns::queue::paused(&mut app, &chat_id));
        let messages = app.read_chat_messages(&chat_id).unwrap();
        assert!(
            messages.iter().any(|m| aiden_json::to_string(m).contains("compact_context")),
            "manual compaction saved compact_context timeline row"
        );
        // Delete runtime state removes rust-runs and effects files cleanly.
        app.delete_chat_runtime_state(&chat_id).unwrap();
    }

    #[test]
    fn no_workspace_chat_binds_its_hidden_chat_folder_on_send() {
        let provider = FakeProvider::start().expect("fake provider");
        let (mut app, _dir) = test_app_with_provider(&provider);
        let hidden = crate::workspaces::create_no_workspace(&app).expect("hidden no-workspace");
        let workspace_id = hidden.get("id").and_then(Value::as_str).unwrap().to_owned();
        let expected_folder = PathBuf::from(hidden.get("folderPath").and_then(Value::as_str).unwrap());
        app.reload_workspaces();

        let chat_id = "chat-no-ws-tools".to_owned();
        app.services
            .chats
            .create(NewChat {
                id: Some(chat_id.clone()),
                workspace_id: Some(workspace_id.clone()),
                provider_id: Some("fake-lm".to_owned()),
                model: Some("fake-model".to_owned()),
                ..NewChat::default()
            })
            .unwrap();
        let reply = provider.enqueue_streamed_reply("List files").unwrap();
        app.start_turn_with(&chat_id, "List files", Vec::new()).expect("no-workspace send starts");
        assert_eq!(lock(&app.services.tool_folders).get(&chat_id), Some(&expected_folder));
        assert_eq!(lock(&app.services.chat_workspaces).get(&chat_id), Some(&(workspace_id, expected_folder)));
        reply.push("Done");
        reply.finish(false);
    }

    #[test]
    fn stop_releases_a_pre_handoff_lease_and_failed_start_persists_terminal_assistant() {
        let provider = FakeProvider::start().expect("fake provider");
        let (mut app, _dir) = test_app_with_provider(&provider);
        let chat_id = app.composer_chat_id();

        let lease = app
            .services
            .admission
            .try_begin(&chat_id, "turn-pre-handoff", crate::app::DOCUMENT_ID, false)
            .expect("lease");
        lease.settle_async_work(false).unwrap();
        assert!(app.open_chat_busy(), "held lease makes the open chat busy");

        // Stop while only the admission lease holds the chat (no LiveTurn yet) revokes it.
        app.stop();
        assert!(!app.services.admission.is_admitted(&chat_id));
        assert!(!app.open_chat_busy());

        // Initialization failure persists the terminal failed assistant message once and ignores stale streams.
        let fail_chat = "chat-init-fail".to_owned();
        app.services
            .chats
            .create(NewChat {
                id: Some(fail_chat.clone()),
                workspace_id: Some("default".to_owned()),
                provider_id: Some("fake-lm".to_owned()),
                model: Some("fake-model".to_owned()),
                ..NewChat::default()
            })
            .unwrap();
        app.turns.live.insert(
            fail_chat.clone(),
            LiveTurn {
                chat_id: fail_chat.clone(),
                stream_id: Some("stream-current".to_owned()),
                provider_id: "fake-lm".to_owned(),
                model: "fake-model".to_owned(),
                ..LiveTurn::default()
            },
        );
        // Stale stream error is ignored.
        apply_event(
            &mut app,
            Event::Started {
                chat_id: fail_chat.clone(),
                stream_id: "stream-stale".to_owned(),
                result: Err(AgentCommandError::Failed("stale failure".to_owned())),
            },
        );
        assert!(app.turns.live.contains_key(&fail_chat));
        assert!(app.read_chat_messages(&fail_chat).unwrap().is_empty());

        // Current stream failure writes the empty failed assistant message.
        apply_event(
            &mut app,
            Event::Started {
                chat_id: fail_chat.clone(),
                stream_id: "stream-current".to_owned(),
                result: Err(AgentCommandError::Failed("model unavailable".to_owned())),
            },
        );
        assert!(!app.turns.live.contains_key(&fail_chat));
        assert_eq!(app.turns.turn_errors.get(&fail_chat).map(String::as_str), Some("model unavailable"));
        let messages = app.read_chat_messages(&fail_chat).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].get("role").and_then(Value::as_str), Some("assistant"));
        assert_eq!(messages[0].get("content").and_then(Value::as_str), Some(""));
        assert_eq!(messages[0].get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str), Some("failed"));
    }

    #[test]
    fn ordinary_chat_turn_registers_and_settles_on_the_shared_legacy_chat_work_host() {
        let provider = FakeProvider::start().expect("fake provider");
        let (mut app, _dir) = test_app_with_provider(&provider);
        let chat_id = "chat-legacy-work-host".to_owned();
        app.services
            .chats
            .create(NewChat {
                id: Some(chat_id.clone()),
                workspace_id: Some("default".to_owned()),
                provider_id: Some("fake-lm".to_owned()),
                model: Some("fake-model".to_owned()),
                ..NewChat::default()
            })
            .unwrap();
        let reply = provider.enqueue_streamed_reply("hello legacy host").expect("enqueue streamed reply");
        app.start_turn_with(&chat_id, "hello legacy host", Vec::new()).expect("chat turn starts");
        let stream_id = app.turns.live.get(&chat_id).and_then(|live| live.stream_id.clone()).expect("live stream");
        assert!(app.turns.legacy_chat_streams.contains_key(&stream_id));
        assert!(app.services.bots.runtime.legacy_chat_work.is_busy(&chat_id));
        reply.push("done");
        reply.finish(false);
        let mut finished = false;
        for _ in 0..600 {
            while let Ok(event) = app.services.events.try_recv() {
                if let crate::app::UiEvent::Turns(turn_event) = event {
                    apply_event(&mut app, turn_event);
                }
            }
            if !app.turns.live.contains_key(&chat_id) {
                finished = true;
                break;
            }
            if let Ok(crate::app::UiEvent::Turns(turn_event)) =
                app.services.events.recv_timeout(std::time::Duration::from_millis(10))
            {
                apply_event(&mut app, turn_event);
            }
        }
        assert!(finished, "the chat turn should finish");
        assert!(!app.services.bots.runtime.legacy_chat_work.is_busy(&chat_id));
        assert!(!app.turns.legacy_chat_streams.contains_key(&stream_id));
    }
}
