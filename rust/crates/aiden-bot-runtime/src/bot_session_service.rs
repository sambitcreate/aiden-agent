//! Production Bot session service (`main/services/bot-runtime/bot-session-service.ts`).
//!
//! Every ingress reaches a Bot's one durable conversation through this service. Commands for one Bot
//! run one at a time; state reads, reply waits and metadata appends stay outside that lane, because
//! the command holding it may be waiting for them.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, SpecTool, ToolFailure, ToolUpdates};
use aiden_bots::file_tool_router::{
    bot_access_private_roots, desktop_bot_protected_roots, set_bot_file_tool_protected_roots,
    set_bot_file_tool_temporary_private_roots,
};
use aiden_bots::messages::shared::is_bot_message_request_id;
use aiden_bots::open_work::stop::{BotLinkedWorkEvidence, BotLinkedWorkInspection};
use aiden_bots::pause_store::{BotPauseOrigin, BotPauseRecord, BotPauseStore, BotPauseStoreOptions};
use aiden_bots::peers::authority::BotPeerInputOrigin;
use aiden_bots::suggest_connection::{
    BotCallLogEntry, CONNECT_CARD_ENTRY_KIND, ConnectCardEntry, SuggestConnectionDeps, has_pending_connect_card,
    suggest_connection_tool,
};
use aiden_core::QuitFence;
use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use aiden_json::Object;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::bot_execution::BotExecutionResumeStatus;
use crate::bot_input_entry::{BotMessageInputMetadata, IssuedBotRoutineInputOrigin};
use crate::bot_linked_work::{
    LinkedWorkEvidenceKind, inspect_linked_bot_work, parse_submission_id, read_linked_bot_work_evidence,
};
use crate::bot_pause_steps::{BotPauseStep, run_bot_pause_steps};
use crate::bot_resume_operations::{
    BotResumeOperationOptions, BotResumeOperationOutcome, consume_bot_resume_operation,
};
use crate::bot_run_access::{BotRunAccess, bot_run_ended};
use crate::bot_tool_policy::{bot_ingress_allows_tool_with_peer, bot_ingress_refusal_with_peer, bot_turn_of_request};
use crate::durable_harness::{
    ASSISTANT_ENTRY_KIND, BeforeToolCallDecision, DurableAgentConfig, DurableConversation, DurableError,
    DurableModelProvider, DurableModelRef, DurableRegistry, HarnessInspection, SubmissionRecord, SubmitInput,
    WithdrawOutcome,
};
use crate::error::BotSignal;
use crate::harness_host::{
    BotHarnessHost, BotHarnessHostCreateResult, BotHarnessHostOptions, BotSuspendOutcome, create_bot_harness_host,
    create_deferred_bot_harness_host,
};
use crate::tools::{BotToolCall, BotToolCandidate, BotToolReplay};

mod input_origin;
mod stop;

pub use input_origin::{BotChatBridgeInput, BotRoutineRepairInput};
use input_origin::{check_provenance, input_entry, is_quiet_request, verified_peer};
pub use stop::{BotStopOutcome, BotStopTarget};

/// Durable transcript entry kind for Bot lifecycle notices (`BOT_NOTICE_ENTRY_KIND`).
pub const BOT_NOTICE_ENTRY_KIND: &str = "aiden.bot-notice";
/// `BOTS_HELD_ELSEWHERE_MESSAGE`.
pub const BOTS_HELD_ELSEWHERE_MESSAGE: &str = "Bots are open in another Aiden window.";

const PENDING_DELETES_FILE: &str = "pending-deletes.json";
const REPLY_LOST_MESSAGE: &str = "The Bot stopped before it could answer this. Send it again.";
const REQUEST_MEMORY: usize = 1_000;

/// Why the service refused (`BotSessionErrorReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotSessionErrorReason {
    BotBusy,
    /// The Bot was idle when checked, and another input won the admission.
    ConversationBusy,
    NeedsModel,
    ModelError,
    Unavailable,
    AccessChanged,
    BotDeleted,
    /// A turn is waiting for Resume (the unattended-send refusal).
    BotPaused,
    /// The person paused the Bot.
    PausedByPerson,
    /// The Bot's month is over its spending limit.
    SpendingLimit,
    /// Unknown prior provider cost or changed receipt requires explicit review.
    SpendingUnconfirmed,
}

impl BotSessionErrorReason {
    /// The TS reason code.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BotBusy | Self::ConversationBusy => "bot_busy",
            Self::NeedsModel => "needs_model",
            Self::ModelError => "model_error",
            Self::Unavailable => "unavailable",
            Self::AccessChanged => "access_changed",
            Self::BotDeleted => "bot_deleted",
            Self::BotPaused => "bot_paused",
            Self::PausedByPerson => "paused_by_person",
            Self::SpendingLimit => "spending_limit",
            Self::SpendingUnconfirmed => "spending_unconfirmed",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::BotBusy | Self::ConversationBusy => "This Bot is busy.",
            Self::NeedsModel => "This Bot needs an AI model.",
            Self::ModelError => "This Bot's AI model is not available right now.",
            Self::Unavailable => BOTS_HELD_ELSEWHERE_MESSAGE,
            Self::AccessChanged => "This Bot's access changed. Review it in Settings.",
            Self::BotDeleted => "This Bot no longer exists.",
            Self::BotPaused => "I got interrupted while working on this.",
            Self::PausedByPerson => "This Bot is paused. Resume it to continue.",
            Self::SpendingLimit => "This Bot reached its spending limit for this month. Allow more to keep going.",
            Self::SpendingUnconfirmed => "This Bot's spending needs review before it can continue.",
        }
    }
}

/// A refused or failed session command. `reason` is absent for storage and programming errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct BotSessionFailure {
    pub reason: Option<BotSessionErrorReason>,
    pub message: String,
    /// The runtime authority's own code (`BotRuntimeAuthorityError.classification`) behind a model refusal.
    pub authority: Option<String>,
}

impl BotSessionFailure {
    fn of(reason: BotSessionErrorReason) -> Self {
        Self { reason: Some(reason), message: reason.message().to_owned(), authority: None }
    }

    pub(crate) fn with(reason: BotSessionErrorReason, message: impl Into<String>) -> Self {
        Self { reason: Some(reason), message: message.into(), authority: None }
    }

    pub fn plain(error: impl std::fmt::Display) -> Self {
        Self { reason: None, message: error.to_string(), authority: None }
    }
}

type Outcome<T> = Result<T, BotSessionFailure>;

/// Visible state of a Bot's session (`BotSessionState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotSessionState {
    Idle,
    NeedsModel,
    /// The Bot has a model, but it cannot be used right now.
    ModelError {
        message: String,
    },
    Running {
        submission_id: String,
    },
    Interrupted {
        submission_id: String,
    },
    Paused {
        since: i64,
        by: String,
        interrupted: Option<String>,
    },
}

impl BotSessionState {
    fn ends_run(&self) -> bool {
        let (kind, interrupted) = match self {
            Self::Idle => ("idle", false),
            Self::NeedsModel => ("needs_model", false),
            Self::ModelError { .. } => ("model_error", false),
            Self::Running { .. } => ("running", false),
            Self::Interrupted { .. } => ("interrupted", true),
            Self::Paused { interrupted, .. } => ("paused", interrupted.is_some()),
        };
        bot_run_ended(kind, interrupted)
    }
}

/// An image sent with a message (`BotInputAttachment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInputAttachment {
    pub mime_type: String,
    /// Base64 bytes.
    pub data: String,
}

/// Input to [`BotSessionService::send`].
#[derive(Debug, Clone)]
pub struct BotSendInput {
    pub text: String,
    pub attachments: Vec<BotInputAttachment>,
    pub request_id: Option<String>,
    /// An Aiden-written prompt: its reply shows, the prompt does not.
    pub hidden: bool,
    pub quiet: bool,
    pub when_busy: Option<String>,
    /// Refuse instead of waiting behind other work (`ifIdle`).
    pub idle_only: bool,
    /// Unattended senders set this: an interrupted Bot belongs to the person.
    pub if_not_interrupted: bool,
    pub entry_kind: Option<String>,
    pub entry_data: Option<serde_json::Value>,
    pub routine_origin: Option<IssuedBotRoutineInputOrigin>,
    pub routine_label: Option<String>,
    /// Host-issued Bot message facts; must match `request_id`.
    pub bot_message: Option<BotMessageInputMetadata>,
    /// Host-issued proof of a paired Bot's delivery; must match the Bot and `request_id`.
    pub peer_origin: Option<BotPeerInputOrigin>,
    /// The desktop chat that sent this text; must match `request_id`.
    pub chat_bridge: Option<BotChatBridgeInput>,
    /// The failed routine this text asks about; must match `request_id`.
    pub routine_repair: Option<BotRoutineRepairInput>,
    /// Ends the wait until this input is accepted, as a Stop of the Bot does.
    pub stop: Option<BotSignal>,
}

impl BotSendInput {
    /// Construct a plain text send input.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            attachments: Vec::new(),
            request_id: None,
            hidden: false,
            quiet: false,
            when_busy: None,
            idle_only: false,
            if_not_interrupted: false,
            entry_kind: None,
            entry_data: None,
            routine_origin: None,
            routine_label: None,
            bot_message: None,
            peer_origin: None,
            chat_bridge: None,
            routine_repair: None,
            stop: None,
        }
    }

    fn content(&self) -> Value {
        if self.attachments.is_empty() {
            return Value::String(self.text.clone());
        }
        let text = (!self.text.is_empty()).then(|| json!({ "type": "text", "text": self.text }));
        let images = self
            .attachments
            .iter()
            .map(|image| json!({ "type": "image", "mimeType": image.mime_type, "data": image.data }));
        Value::Array(text.into_iter().chain(images).collect())
    }
}

/// Outcome of [`BotSessionService::resume_with_options`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotResumeResult {
    pub resumed: bool,
    pub replayed: bool,
    /// Why the Bot may not continue this turn (`access_changed` or `bot_missing`).
    pub blocked: Option<String>,
}

/// Outcome of [`BotSessionService::initialize`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotSessionInitReport {
    pub interrupted_bots: Vec<String>,
    pub swept_orphans: Vec<String>,
}

/// Result of [`BotSessionService::send`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSendResult {
    pub submission_id: String,
    pub deduped: bool,
}

/// How a reply wait ended (`BotReplyOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotReplyOutcome {
    Completed {
        text: String,
    },
    /// `reason` is the runtime's code and `detail` the provider's own words.
    Failed {
        error: String,
        reason: Option<String>,
        detail: Option<String>,
    },
    /// No answer now. `settled`: it ended without one for good; otherwise Resume can still answer it.
    Interrupted {
        settled: bool,
    },
}

/// Remove's outcome (`BotWithdrawResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotWithdrawResult {
    Withdrawn,
    Started,
    Gone,
}

/// Delete effect callback run during [`BotSessionService::delete_bot`].
pub type BotDeleteEffect =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type ResolveModel = Arc<dyn Fn(String) -> BoxFuture<Result<Option<DurableModelRef>, String>> + Send + Sync>;
type KnownBotIds = Arc<dyn Fn() -> BoxFuture<Result<HashSet<String>, String>> + Send + Sync>;
type BotNotify = Arc<dyn Fn(&str) + Send + Sync>;

/// Options for [`create_bot_session_service`].
pub struct BotSessionServiceOptions {
    pub profile_dir: PathBuf,
    pub config_dir: Option<PathBuf>,
    pub service_dir: Option<PathBuf>,
    pub models: Arc<dyn Fn(&str) -> Arc<dyn DurableModelProvider> + Send + Sync>,
    pub build_registry: Option<Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync>>,
    pub resolve_model: ResolveModel,
    pub known_bot_ids: Option<KnownBotIds>,
    pub after_paused: Vec<BotPauseStep>,
    pub delete_effects: Vec<BotDeleteEffect>,
    pub on_pause_error: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
    pub on_deleted: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

/// Why a Bot's configured model could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotModelFailure {
    pub message: String,
    /// `BotRuntimeAuthorityError.classification`, when the runtime authority refused it.
    pub authority: Option<String>,
}

/// Result of execution admission before an input is placed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotExecutionAdmission {
    pub claim_id: String,
    pub model: DurableModelRef,
}

/// Execution hooks installed by [`crate::bot_execution::create_bot_execution_service`].
pub trait BotSessionExecution: Send + Sync {
    /// Waits for what a claim for `bot_id` reads. `stop` ends the wait.
    fn prepare(
        &self,
        _bot_id: &str,
        _connector_server_id: Option<String>,
        _stop: BotSignal,
    ) -> BoxFuture<Result<(), BotSessionFailure>> {
        Box::pin(async { Ok(()) })
    }
    /// Admit a claim and resolve its model before the input is submitted. `stop` ends what it waits
    /// for, and the input is refused with [`SEND_STOPPED`].
    fn admit(
        &self,
        bot_id: &str,
        input: &BotSendInput,
        conversation: &DurableConversation,
        stop: BotSignal,
    ) -> BoxFuture<Result<BotExecutionAdmission, BotSessionFailure>>;
    /// Record the durable submission id on the claim and its task binding document.
    fn record_submission(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        claim_id: &str,
        request_id: Option<&str>,
        submission_id: &str,
    ) -> BoxFuture<Result<(), String>>;
    /// Release an unsubmitted plain message's claim.
    fn release_unsubmitted(&self, bot_id: &str, request_id: Option<&str>) -> BoxFuture<Result<(), String>>;
    /// Reconcile and apply cost-consent / Resume CAS before the harness resumes.
    fn prepare_resume(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        interrupted_submission_id: &str,
        operation_id: Option<&str>,
        options: Option<&BotResumeOperationOptions>,
        automatic: bool,
    ) -> BoxFuture<Result<DurableModelRef, BotSessionFailure>>;
    /// Execution Resume status (`executionResumeStatus`).
    fn resume_status(
        &self,
        bot_id: &str,
        interrupted_submission_id: Option<&str>,
    ) -> BoxFuture<Result<BotExecutionResumeStatus, BotSessionFailure>>;
    /// Reconcile offline responses before a dismissal.
    fn before_dismiss(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
    ) -> BoxFuture<Result<(), BotSessionFailure>>;
    /// Notify the port after a dismissed or stopped turn.
    fn dismissed(&self, bot_id: &str, conversation: &DurableConversation, submission_id: Option<&str>)
    -> BoxFuture<()>;
    /// Wrap the session's model provider with execution semantics.
    fn wrap_models(&self, bot_id: &str, base: Arc<dyn DurableModelProvider>) -> Arc<dyn DurableModelProvider>;
    /// Install execution registry hooks.
    fn install_registry(&self, bot_id: &str, registry: &DurableRegistry);
    /// Wrap the registry's tools for the active execution scope after tool preparation.
    fn prepare_registry(&self, bot_id: &str);
}

/// What `work` ends with, unless the person stops the Bot first.
async fn unless_stopped<T>(
    stop: &BotSignal,
    work: impl Future<Output = Result<T, BotSessionFailure>>,
) -> Result<T, BotSessionFailure> {
    tokio::select! {
        biased;
        () = stop.cancelled() => Err(BotSessionFailure::with(BotSessionErrorReason::Unavailable, SEND_STOPPED)),
        done = work => done,
    }
}

/// Why an input was refused when the person stopped the Bot before it was accepted.
pub const SEND_STOPPED: &str = "You stopped this message before it was sent.";

/// Host callbacks of [`create_bot_session_service_with_hooks`]. Each one left out keeps the TS default.
#[derive(Clone, Default)]
pub struct BotSessionServiceHooks {
    /// Used instead of `BotSessionServiceOptions::resolve_model` when the host can say that the runtime
    /// authority refused the model, so a routine records the typed reason.
    pub resolve_model:
        Option<Arc<dyn Fn(String) -> BoxFuture<Result<Option<DurableModelRef>, BotModelFailure>> + Send + Sync>>,
    /// The refusal to show when this Bot's month is over its spending limit.
    pub spending_refusal: Option<Arc<dyn Fn(String) -> BoxFuture<Result<Option<String>, String>> + Send + Sync>>,
    /// Check, at Resume, that the Bot may still do the interrupted work. `Err` names why not
    /// (`access_changed` or `bot_missing`), and nothing runs.
    pub readmit: Option<Arc<dyn Fn(String) -> BoxFuture<Result<(), String>> + Send + Sync>>,
    /// Runs before anything of a deleted Bot is erased.
    pub before_delete: Option<BotDeleteEffect>,
    /// Every published state, after its run grants were cleared.
    pub on_state_change: Option<Arc<dyn Fn(&str, &BotSessionState) + Send + Sync>>,
    /// The pause is recorded and the running turn is not closed yet.
    pub on_paused: Option<BotNotify>,
    /// The pause is cleared; runs outside the Bot's lane, so it may append entries.
    pub on_unpaused: Option<Arc<dyn Fn(String, BotPauseRecord) -> BoxFuture<Result<(), String>> + Send + Sync>>,
    /// An interrupted turn runs again.
    pub on_resumed: Option<BotNotify>,
    /// A running reply was stopped, or an interrupted one dismissed.
    pub on_stopped: Option<BotNotify>,
    /// A person's own message was accepted (counted once).
    pub on_person_message: Option<Arc<dyn Fn(&str, &DurableModelRef) + Send + Sync>>,
    /// A failure that does not change the command's outcome.
    pub on_report: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
    /// Rebuild the Bot's offered tools and fixed sections before a run prepares (`registry.refresh()`
    /// in the TS session). The turn argument is the input whose ingress is preparing the tools:
    /// ordinary sends and queued replies always prepare the attended set (`None`); each run's own
    /// ingress is enforced on its calls instead.
    pub prepare_tools: Option<Arc<dyn Fn(String, Option<String>) -> BoxFuture<Result<(), String>> + Send + Sync>>,
    /// Optional hook run whenever a Bot's session opens from disk.
    pub on_session_open: Option<Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>>,
    /// How long a pause waits for the running turn to close.
    pub suspend_timeout_ms: Option<u64>,
    pub idle_close_ms: Option<u64>,
    /// Take the profile lock when a Bot is first used instead of now, so another window that holds
    /// it makes Bot commands fail rather than this service's creation.
    pub defer_profile_lock: bool,
    /// Optional `PRAGMA max_page_count` override for Bot SQLite sessions.
    pub sqlite_max_page_count: Option<u32>,
    /// Off-thread SQLite startup preflight configuration.
    pub sqlite_preflight: Option<crate::sqlite_preflight::SqlitePreflightOptions>,
    /// Opt-in throttled idle compaction configuration.
    pub idle_compaction: Option<crate::session_compaction::SessionCompactionRunOptions>,
    /// Execution integration installed by `create_bot_execution_service`.
    pub execution: Option<Arc<dyn BotSessionExecution>>,
}

struct ServiceInner {
    roots: BotRoots,
    host: BotHarnessHost,
    pause_store: Arc<BotPauseStore>,
    run_access: BotRunAccess,
    resolve_model: ResolveModel,
    known_bot_ids: Option<KnownBotIds>,
    after_paused: Vec<BotPauseStep>,
    delete_effects: Vec<BotDeleteEffect>,
    on_pause_error: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
    on_deleted: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    hooks: BotSessionServiceHooks,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    lanes: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    pending_deletes: PathBuf,
    pending_deletes_lane: AsyncMutex<()>,
    /// Request ids sent with `quiet` or `hidden` in this process; durable prefixes cover restarts.
    quiet_inputs: Mutex<HashMap<String, HashSet<String>>>,
    /// What stops the inputs that are not accepted yet, by Bot.
    sending: Mutex<HashMap<String, BotSignal>>,
    deleted: Mutex<HashSet<String>>,
    /// Interrupted turns whose Resume was refused because the Bot's access changed.
    blocked: Mutex<HashMap<String, String>>,
    /// Bots a pause could not close within its bound: the close keeps running, so reads skip them.
    suspending: Mutex<HashSet<String>>,
    /// Dismiss outcomes by request id.
    answered: Mutex<Vec<(String, BotSessionState)>>,
    shut_down: AtomicBool,
    /// The app's fence: a committed quit refuses new Bot work before the service itself closes.
    quit: OnceLock<QuitFence>,
}

/// Production Bot session runtime coordinating harnesses, pause state, security roots, and lifecycle.
#[derive(Clone)]
pub struct BotSessionService {
    inner: Arc<ServiceInner>,
}

/// The way back from the execution to the service that owns it: an owning reference would keep both,
/// and every session file they opened, for as long as the process lives.
pub(crate) struct WeakBotSessionService(Weak<ServiceInner>);

impl WeakBotSessionService {
    pub(crate) fn upgrade(&self) -> Option<BotSessionService> {
        Some(BotSessionService { inner: self.0.upgrade()? })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Protected desktop roots fenced off from every Bot file tool and agent config write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotProtectedRoots {
    pub profile_dir: PathBuf,
    pub config_dir: PathBuf,
    pub service_dir: PathBuf,
}

static PROTECTED_ROOTS_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Install the desktop app's protected Bot file-tool roots, temporary private roots, and protected
/// agent config roots before any Bot turn runs.
pub fn install_bot_protected_roots(roots: &BotProtectedRoots) {
    let profile_dir = roots.profile_dir.clone();
    let config_dir = roots.config_dir.clone();
    let service_dir = roots.service_dir.clone();
    set_bot_file_tool_protected_roots(Arc::new(move || {
        desktop_bot_protected_roots(&profile_dir, &config_dir, &service_dir)
    }));
    let profile_dir = roots.profile_dir.clone();
    let config_dir = roots.config_dir.clone();
    set_bot_file_tool_temporary_private_roots(Arc::new(move || bot_access_private_roots(&profile_dir, &config_dir)));
    aiden_tools::coding::add_protected_agent_config_roots(&[
        roots.profile_dir.join("hooks"),
        roots.profile_dir.join("subagent-forks"),
        roots.profile_dir.join("workflow-resources-trust.json"),
        roots.config_dir.join("agents"),
    ]);
    PROTECTED_ROOTS_INSTALLED.store(true, Ordering::SeqCst);
}

/// Whether [`install_bot_protected_roots`] has been called in this process.
pub fn bot_protected_roots_installed() -> bool {
    PROTECTED_ROOTS_INSTALLED.load(Ordering::SeqCst)
}

/// Fail-closed guard for hosts (e.g. `aiden-desktop`) to assert before running a Bot turn.
pub fn require_bot_protected_roots() -> Result<(), String> {
    if bot_protected_roots_installed() {
        Ok(())
    } else {
        Err("Bot protected roots have not been installed before starting a Bot turn.".to_owned())
    }
}

/// Determine whether a turn's committed `request_ids` carry any peer-Bot ingress (`peer_ingress`).
pub fn bot_turn_is_peer_ingress(request_ids: &[Option<String>]) -> bool {
    request_ids.iter().any(|id| is_bot_message_request_id(id.as_deref()))
}

#[derive(Clone)]
struct BotRoots {
    profile_dir: PathBuf,
    config_dir: PathBuf,
    service_dir: PathBuf,
}

impl BotRoots {
    /// Fence the app's own files from every Bot file tool. Agent config roots are added, never
    /// replaced: the hook store and others registered by the app must stay protected.
    fn install(&self) {
        install_bot_protected_roots(&BotProtectedRoots {
            profile_dir: self.profile_dir.clone(),
            config_dir: self.config_dir.clone(),
            service_dir: self.service_dir.clone(),
        });
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingDeletes {
    version: u32,
    bot_ids: Vec<String>,
}

/// Bots whose delete started and has not finished every step.
fn read_pending_deletes(file: &Path) -> Result<Vec<String>, String> {
    let raw = match std::fs::read(file) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    serde_json::from_slice::<PendingDeletes>(&raw)
        .ok()
        .filter(|record| record.version == 1)
        .map(|record| record.bot_ids)
        .ok_or_else(|| "The pending Bot delete record is unreadable.".to_owned())
}

/// Whether a Bot's delete has started: the fence for routine grants stored elsewhere.
pub fn bot_session_deletion_pending(profile_dir: &Path, bot_id: &str) -> Result<bool, String> {
    let pending = read_pending_deletes(&profile_dir.join("bots").join(PENDING_DELETES_FILE))?;
    Ok(pending.iter().any(|id| id == bot_id))
}

/// Construct a [`BotSessionService`] and install process-wide Bot protected file-tool roots.
pub fn create_bot_session_service(opts: BotSessionServiceOptions) -> Result<BotSessionService, String> {
    create_bot_session_service_with_hooks(opts, BotSessionServiceHooks::default())
}

/// [`create_bot_session_service`] with the host's callbacks.
pub fn create_bot_session_service_with_hooks(
    mut opts: BotSessionServiceOptions,
    hooks: BotSessionServiceHooks,
) -> Result<BotSessionService, String> {
    let roots = BotRoots {
        config_dir: opts.config_dir.unwrap_or_else(|| opts.profile_dir.clone()),
        service_dir: opts.service_dir.unwrap_or_else(|| opts.profile_dir.join("bot-service")),
        profile_dir: opts.profile_dir,
    };
    roots.install();

    let base_registry = opts.build_registry.take().unwrap_or_else(|| Arc::new(|_| DurableRegistry::new()));
    let execution = hooks.execution.clone();
    let spending_refusal = hooks.spending_refusal.clone();
    // Checked again before every model request: queued, resumed and continued work passes no send.
    let registry_execution = execution.clone();
    let build_registry: Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync> = Arc::new(move |bot_id| {
        let registry = base_registry(bot_id);
        if let Some(refusal) = spending_refusal.clone() {
            let bot_id = bot_id.to_owned();
            registry.on_before_request(Arc::new(move |_, request, _| {
                let refusal = refusal(bot_id.clone());
                Box::pin(async move { refusal.await?.map_or(Ok(request), Err) })
            }));
        }
        // Each run enforces the ingress of the inputs it actually serves (`turnAllows` in the TS
        // extension): a tool stays declared so every turn shares one cached list, and a call the
        // run's own inputs may not make is blocked with the reason naming the condition.
        registry.on_before_tool_call(Arc::new(|_conversation, tool_call, _arguments, api, _signal| {
            Box::pin(async move {
                let ids = api.run_request_ids();
                let refs: Vec<Option<&str>> = ids.iter().map(|id| id.as_deref()).collect();
                if !bot_ingress_allows_tool_with_peer(&tool_call.name, &refs, false) {
                    return Ok(BeforeToolCallDecision::Block(bot_ingress_refusal_with_peer(
                        &tool_call.name,
                        &refs,
                        false,
                    )));
                }
                Ok(BeforeToolCallDecision::Allow)
            })
        }));
        if let Some(execution) = &registry_execution {
            execution.install_registry(bot_id, &registry);
        }
        registry
    });
    let base_models = opts.models;
    let models_execution = execution.clone();
    let models: Arc<dyn Fn(&str) -> Arc<dyn DurableModelProvider> + Send + Sync> = Arc::new(move |bot_id| {
        let base = base_models(bot_id);
        match &models_execution {
            Some(execution) => execution.wrap_models(bot_id, base),
            None => base,
        }
    });
    let host_options = BotHarnessHostOptions {
        profile_dir: roots.profile_dir.clone(),
        build_registry,
        models,
        idle_close_ms: hooks.idle_close_ms,
        max_retries: None,
        now: opts.now.clone(),
        on_report: hooks.on_report.clone(),
    };
    let host = if hooks.defer_profile_lock {
        create_deferred_bot_harness_host(host_options)
    } else {
        match create_bot_harness_host(host_options).map_err(|e| e.to_string())? {
            BotHarnessHostCreateResult::Host(h) => h,
            BotHarnessHostCreateResult::Unavailable { .. } => return Err(BOTS_HELD_ELSEWHERE_MESSAGE.to_owned()),
        }
    };
    if let Some(max_pages) = hooks.sqlite_max_page_count {
        host.set_sqlite_max_page_count(max_pages);
    }
    if let Some(preflight) = hooks.sqlite_preflight.clone() {
        host.set_sqlite_preflight(preflight);
    }
    if hooks.idle_compaction.is_some() {
        host.set_idle_compaction(hooks.idle_compaction);
    }
    let session_open = hooks.on_session_open.clone();
    if hooks.defer_profile_lock {
        // Read once the profile is ours: another window may have deleted a Bot since this one started.
        let pending = host.bots_dir().join(PENDING_DELETES_FILE);
        host.set_on_open(Arc::new(move |bot_id| {
            if read_pending_deletes(&pending)?.iter().any(|id| id == bot_id) {
                return Err(format!("Bot {bot_id} is being deleted."));
            }
            session_open.as_ref().map_or(Ok(()), |hook| hook(bot_id))
        }));
    } else if let Some(hook) = session_open {
        host.set_on_open(hook);
    }

    let pause_dir = roots.service_dir.clone();
    let mut pause_opts = BotPauseStoreOptions::new(move || pause_dir.clone());
    if let Some(ref now) = opts.now {
        let now_c = Arc::clone(now);
        pause_opts = pause_opts.with_now(move || now_c());
    }
    let now = opts.now.unwrap_or_else(|| Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())));
    let now_for_access = Arc::clone(&now);
    let pending_deletes = host.bots_dir().join(PENDING_DELETES_FILE);
    // A delete cut short by a crash still owns the Bot: never reopen its session.
    let deleted = match read_pending_deletes(&pending_deletes) {
        Ok(ids) => ids.into_iter().collect(),
        // Every open checks the record again and refuses while it is unreadable.
        Err(_) if hooks.defer_profile_lock => HashSet::new(),
        Err(error) => return Err(error),
    };

    Ok(BotSessionService {
        inner: Arc::new(ServiceInner {
            roots,
            host,
            pause_store: Arc::new(BotPauseStore::new(pause_opts)),
            run_access: BotRunAccess::new(move || now_for_access()),
            resolve_model: opts.resolve_model,
            known_bot_ids: opts.known_bot_ids,
            after_paused: opts.after_paused,
            delete_effects: opts.delete_effects,
            on_pause_error: opts.on_pause_error,
            on_deleted: opts.on_deleted,
            hooks,
            now,
            lanes: Mutex::new(HashMap::new()),
            pending_deletes,
            pending_deletes_lane: AsyncMutex::new(()),
            quiet_inputs: Mutex::new(HashMap::new()),
            sending: Mutex::new(HashMap::new()),
            deleted: Mutex::new(deleted),
            blocked: Mutex::new(HashMap::new()),
            suspending: Mutex::new(HashSet::new()),
            answered: Mutex::new(Vec::new()),
            shut_down: AtomicBool::new(false),
            quit: OnceLock::new(),
        }),
    })
}

/// The unfinished input at the front of a Bot's work: the running one, or the one waiting for Resume.
fn unfinished(inspection: &HarnessInspection) -> Option<BotSessionState> {
    if let Some(id) = inspection.active_submissions.first() {
        return Some(BotSessionState::Running { submission_id: id.clone() });
    }
    let waiting = inspection.interrupted_submissions.first();
    waiting.map(|id| BotSessionState::Interrupted { submission_id: id.clone() })
}

fn assistant_text(message: Option<&Value>) -> String {
    let parts = message.and_then(|message| message.get("content")).and_then(Value::as_array);
    let texts = parts.into_iter().flatten().filter(|part| part.get("type").and_then(Value::as_str) == Some("text"));
    texts.filter_map(|part| part.get("text").and_then(Value::as_str)).collect()
}

/// The final answer entry a turn committed after its input was placed, when a storage failure
/// struck before the input could be settled. A partial answer (`aborted`), a tool round
/// (`toolUse`) or a tool result after the answer is not a final answer.
fn committed_answer_text(conversation: &DurableConversation, record: &SubmissionRecord) -> Option<String> {
    let after = record.entry?;
    let entries = conversation.context(None).ok()?.entries;
    let mut answer = None;
    for entry in entries.into_iter().filter(|entry| entry.id > after) {
        if entry.kind == ASSISTANT_ENTRY_KIND {
            let Some(message) = entry.model.first() else { continue };
            let has_tool_calls = message.get("content").and_then(Value::as_array).is_some_and(|blocks| {
                blocks.iter().any(|block| block.get("type").and_then(Value::as_str) == Some("toolCall"))
            });
            let stop = message.get("stopReason").and_then(Value::as_str).unwrap_or("stop");
            if stop == "stop" && !has_tool_calls {
                answer = Some(assistant_text(Some(message)));
            } else {
                answer = None;
            }
        } else if entry.kind == crate::durable_harness::TOOL_RESULT_ENTRY_KIND {
            answer = None;
        }
    }
    answer
}

/// `suggestConnectionCandidate`: `suggest_connection` bound per call. Its card is appended through
/// the calling conversation's own durable entry write (never the harness host, whose per-Bot lock
/// a pause, quit or delete holds while it waits for the call to end), and a waiting card is read
/// from that same conversation's entries.
pub fn suggest_connection_candidate(
    bot_id: impl Into<String>,
    is_connected: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    bot_lacks_connection: Option<Arc<dyn Fn(&str, &str) -> bool + Send + Sync>>,
    chat_lacks_connection: Option<Arc<dyn Fn(&str, &str) -> bool + Send + Sync>>,
    is_dismissed: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
) -> BotToolCandidate {
    let bot_id = bot_id.into();
    let template = suggest_connection_tool(
        bot_id.clone(),
        SuggestConnectionDeps {
            is_connected: Arc::clone(&is_connected),
            bot_lacks_connection: bot_lacks_connection.clone(),
            chat_lacks_connection: chat_lacks_connection.clone(),
            is_dismissed: Arc::clone(&is_dismissed),
            append_connect_card: Arc::new(|_, _| Err("Suggesting a connection needs a Bot conversation.".to_owned())),
            has_pending_card: None,
        },
    );
    let name = template.name.clone();
    let label = template.label.clone();
    let description = template.description.clone();
    let parameters = template.parameters.clone();
    let schema: Arc<dyn AgentTool> = Arc::new(SpecTool(template));
    BotToolCandidate::bound(schema, Some(BotToolReplay::Unsafe), move |call| {
        Arc::new(BoundSuggestConnectionTool {
            bot_id: bot_id.clone(),
            name: name.clone(),
            label: label.clone(),
            description: description.clone(),
            parameters: parameters.clone(),
            is_connected: Arc::clone(&is_connected),
            bot_lacks_connection: bot_lacks_connection.clone(),
            chat_lacks_connection: chat_lacks_connection.clone(),
            is_dismissed: Arc::clone(&is_dismissed),
            call,
        })
    })
}

struct BoundSuggestConnectionTool {
    bot_id: String,
    name: String,
    label: String,
    description: String,
    parameters: aiden_json::Value,
    is_connected: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    bot_lacks_connection: Option<Arc<dyn Fn(&str, &str) -> bool + Send + Sync>>,
    chat_lacks_connection: Option<Arc<dyn Fn(&str, &str) -> bool + Send + Sync>>,
    is_dismissed: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
    call: BotToolCall,
}

#[async_trait::async_trait]
impl AgentTool for BoundSuggestConnectionTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let append = self.call.append_entry.clone();
        let entries = self.call.entries.clone();
        let deps = SuggestConnectionDeps {
            is_connected: Arc::clone(&self.is_connected),
            bot_lacks_connection: self.bot_lacks_connection.clone(),
            chat_lacks_connection: self.chat_lacks_connection.clone(),
            is_dismissed: Arc::clone(&self.is_dismissed),
            append_connect_card: Arc::new(move |_bot_id, card: ConnectCardEntry| {
                let Some(append) = append.as_ref() else {
                    return Err("Suggesting a connection needs a Bot conversation.".to_owned());
                };
                let data = serde_json::to_value(&card).map_err(|error| error.to_string())?;
                append(CONNECT_CARD_ENTRY_KIND, data).map_err(|error| error.message().to_owned())
            }),
            has_pending_card: Some(Arc::new(move |_bot_id: &str, plugin_id: &str| {
                let Some(entries) = entries.as_ref() else { return Ok(false) };
                let rows = entries().map_err(|error| error.message().to_owned())?;
                let newest_first: Vec<BotCallLogEntry> = rows
                    .into_iter()
                    .enumerate()
                    .map(|(index, (kind, data))| BotCallLogEntry {
                        id: u64::MAX - index as u64,
                        kind,
                        head: None,
                        data: crate::tools::to_aiden(&data),
                    })
                    .collect();
                Ok(has_pending_connect_card(&newest_first, plugin_id))
            })),
        };
        let tool = SpecTool(suggest_connection_tool(self.bot_id.clone(), deps));
        tool.execute(tool_call_id, arguments, signal, updates).await
    }
}

impl ServiceInner {
    /// What stops an input of `bot_id` that is not accepted yet: a Stop of the Bot, or the input's `own`.
    fn stops_sending(&self, bot_id: &str, own: Option<BotSignal>) -> BotSignal {
        let stop = lock(&self.sending).entry(bot_id.to_owned()).or_default().clone();
        own.map_or(stop.clone(), |own| BotSignal::any(&[stop, own]))
    }

    /// Wait for this Bot's earlier commands to finish.
    async fn lane(&self, bot_id: &str) -> OwnedMutexGuard<()> {
        let lane = Arc::clone(lock(&self.lanes).entry(bot_id.to_owned()).or_default());
        lane.lock_owned().await
    }

    fn report(&self, bot_id: &str, message: &str) {
        if let Some(on_report) = &self.hooks.on_report {
            on_report(bot_id, message);
        }
    }

    fn is_deleted(&self, bot_id: &str) -> bool {
        lock(&self.deleted).contains(bot_id)
    }

    fn is_shut_down(&self) -> bool {
        self.shut_down.load(Ordering::SeqCst) || self.quit.get().is_some_and(QuitFence::is_committed)
    }

    fn assert_open(&self, bot_id: &str) -> Outcome<()> {
        if self.is_deleted(bot_id) {
            return Err(BotSessionFailure::of(BotSessionErrorReason::BotDeleted));
        }
        if self.is_shut_down() {
            return Err(BotSessionFailure::with(
                BotSessionErrorReason::Unavailable,
                "The Bot runtime is shutting down.",
            ));
        }
        Ok(())
    }

    /// Refuse while paused. An unreadable pause file refuses too.
    fn assert_not_paused(&self, bot_id: &str) -> Outcome<()> {
        match self.pause_store.get(bot_id).map_err(BotSessionFailure::plain)? {
            Some(_) => Err(BotSessionFailure::of(BotSessionErrorReason::PausedByPerson)),
            None => Ok(()),
        }
    }

    /// Open the Bot and tell its transcript when a damaged session was set aside.
    async fn open(&self, bot_id: &str) -> Outcome<DurableConversation> {
        self.assert_open(bot_id)?;
        let opened = self.host.open(bot_id).await.map_err(BotSessionFailure::plain)?;
        if let Some(moved_to) = opened.recovered_corrupt_file {
            write_notice(&opened.conversation, json!({ "notice": "session_reset", "movedTo": moved_to }))?;
        }
        Ok(opened.conversation)
    }

    /// What is unfinished now, without opening a closed Bot.
    async fn unfinished(&self, bot_id: &str) -> Outcome<Option<BotSessionState>> {
        if lock(&self.suspending).contains(bot_id) || !self.host.is_open(bot_id) {
            return Ok(None);
        }
        let inspection = self.host.inspect(bot_id).await.map_err(BotSessionFailure::plain)?;
        Ok(unfinished(&inspection))
    }

    /// Current state without taking the Bot's lane. Without `resolve_model` a Bot with no usable model
    /// reads as idle.
    async fn current_state(&self, bot_id: &str, resolve_model: bool) -> Outcome<BotSessionState> {
        if self.is_deleted(bot_id) {
            return Ok(BotSessionState::Idle);
        }
        // For display only: every action reads the store itself and refuses when it cannot.
        let pause = self.pause_store.get(bot_id).unwrap_or_else(|error| {
            self.report(bot_id, &error.to_string());
            None
        });
        let unfinished = match self.unfinished(bot_id).await {
            Ok(state) => state,
            Err(error) if pause.is_some() => {
                self.report(bot_id, &error.message);
                None
            }
            Err(error) => return Err(error),
        };
        if let Some(pause) = pause {
            let interrupted = match unfinished {
                Some(BotSessionState::Running { submission_id } | BotSessionState::Interrupted { submission_id }) => {
                    Some(submission_id)
                }
                _ => None,
            };
            return Ok(BotSessionState::Paused { since: pause.since, by: pause.by.as_str().to_owned(), interrupted });
        }
        if let Some(state) = unfinished {
            return Ok(state);
        }
        if !resolve_model || self.hooks.execution.is_some() {
            return Ok(BotSessionState::Idle);
        }
        Ok(match self.model(bot_id).await {
            Ok(Some(_)) => BotSessionState::Idle,
            Ok(None) => BotSessionState::NeedsModel,
            Err(error) => BotSessionState::ModelError { message: error.message },
        })
    }

    /// The Bot's model; a failure always has a message for the person.
    async fn model(&self, bot_id: &str) -> Result<Option<DurableModelRef>, BotModelFailure> {
        let resolved = match &self.hooks.resolve_model {
            Some(resolve_model) => resolve_model(bot_id.to_owned()).await,
            None => (self.resolve_model)(bot_id.to_owned())
                .await
                .map_err(|message| BotModelFailure { message, authority: None }),
        };
        resolved.map_err(|error| BotModelFailure {
            message: if error.message.is_empty() {
                BotSessionErrorReason::ModelError.message().to_owned()
            } else {
                error.message
            },
            authority: error.authority,
        })
    }

    fn publish(&self, bot_id: &str, state: BotSessionState) -> BotSessionState {
        if state.ends_run() {
            self.run_access.clear_bot(bot_id);
        }
        if let Some(on_state_change) = &self.hooks.on_state_change {
            on_state_change(bot_id, &state);
        }
        state
    }

    async fn publish_current(&self, bot_id: &str) -> Outcome<BotSessionState> {
        let state = self.current_state(bot_id, self.hooks.execution.is_none()).await?;
        Ok(self.publish(bot_id, state))
    }

    /// Bind an already admitted model, prepare tools, and configure the conversation.
    async fn prepare_run_with_model(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        model: DurableModelRef,
    ) -> Outcome<()> {
        self.roots.install();
        if let Some(prepare_tools) = &self.hooks.prepare_tools {
            // Attended preparation: never the request id of the input being sent, so a queued
            // Bot reply cannot replace the tool inventory of the person's active turn.
            prepare_tools(bot_id.to_owned(), None).await.map_err(BotSessionFailure::plain)?;
        }
        let agent = DurableAgentConfig { model: Some(model), system_prompt: conversation.system_prompt() };
        conversation.configure(agent).map_err(BotSessionFailure::plain)?;
        if let Some(execution) = &self.hooks.execution {
            execution.prepare_registry(bot_id);
        }
        Ok(())
    }

    /// Bind the Bot's current model before anything runs.
    async fn prepare_to_run(&self, bot_id: &str, conversation: &DurableConversation) -> Outcome<DurableModelRef> {
        let model = match self.model(bot_id).await {
            Ok(Some(model)) => model,
            Ok(None) => return Err(BotSessionFailure::of(BotSessionErrorReason::NeedsModel)),
            Err(BotModelFailure { message, authority }) => {
                return Err(BotSessionFailure {
                    authority,
                    ..BotSessionFailure::with(BotSessionErrorReason::ModelError, message)
                });
            }
        };
        self.prepare_run_with_model(bot_id, conversation, model.clone()).await?;
        Ok(model)
    }

    async fn dismiss_interrupted_with_execution(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        submission_id: &str,
    ) -> Outcome<()> {
        if let Some(execution) = &self.hooks.execution {
            execution.before_dismiss(bot_id, conversation).await?;
        }
        self.dismiss_interrupted(bot_id, conversation, submission_id).await?;
        if let Some(execution) = &self.hooks.execution {
            execution.dismissed(bot_id, conversation, Some(submission_id)).await;
        }
        Ok(())
    }

    /// End the interrupted turn without running it, and mark its partial answer.
    async fn dismiss_interrupted(
        &self,
        bot_id: &str,
        conversation: &DurableConversation,
        submission_id: &str,
    ) -> Outcome<()> {
        conversation.abort().await.map_err(BotSessionFailure::plain)?;
        write_notice(conversation, json!({ "notice": "interrupted", "submissionId": submission_id }))?;
        lock(&self.blocked).remove(bot_id);
        Ok(())
    }

    /// Add or remove a Bot in the durable pending-delete record, one writer at a time.
    async fn record_pending_delete(&self, bot_id: &str, pending: bool) -> Outcome<()> {
        let _lane = self.pending_deletes_lane.lock().await;
        let mut bot_ids = read_pending_deletes(&self.pending_deletes).map_err(BotSessionFailure::plain)?;
        if pending == bot_ids.iter().any(|id| id == bot_id) {
            return Ok(());
        }
        if pending {
            bot_ids.push(bot_id.to_owned());
        } else {
            bot_ids.retain(|id| id != bot_id);
        }
        let bytes = serde_json::to_vec(&PendingDeletes { version: 1, bot_ids }).map_err(BotSessionFailure::plain)?;
        let options = WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() };
        write_file_atomic(&self.pending_deletes, &bytes, options).map_err(BotSessionFailure::plain)
    }

    fn is_quiet(&self, bot_id: &str, request_id: &str) -> bool {
        is_quiet_request(request_id) || lock(&self.quiet_inputs).get(bot_id).is_some_and(|ids| ids.contains(request_id))
    }

    fn is_quiet_record(&self, bot_id: &str, record: &SubmissionRecord) -> bool {
        record.request_id.as_deref().is_some_and(|id| self.is_quiet(bot_id, id))
    }
}

fn write_notice(conversation: &DurableConversation, notice: Value) -> Outcome<()> {
    conversation.append_entry(BOT_NOTICE_ENTRY_KIND, Some(notice), Vec::new()).map_err(BotSessionFailure::plain)?;
    Ok(())
}

impl BotSessionService {
    /// Fence the app's own files from every Bot file tool. Runs at creation and before every turn.
    pub fn ensure_protected_roots(&self) {
        self.inner.roots.install();
    }

    /// Access the underlying [`BotRunAccess`] store.
    pub fn run_access(&self) -> &BotRunAccess {
        &self.inner.run_access
    }

    /// Open (lazily) and return `bot_id`'s durable conversation.
    pub async fn conversation(&self, bot_id: &str) -> Result<DurableConversation, String> {
        self.try_conversation(bot_id).await.map_err(|error| error.message)
    }

    /// [`Self::conversation`] with the reason a refusal carries.
    pub async fn try_conversation(&self, bot_id: &str) -> Result<DurableConversation, BotSessionFailure> {
        self.inner.open(bot_id).await
    }

    /// Current visible state of `bot_id`.
    pub async fn state(&self, bot_id: &str) -> Result<BotSessionState, String> {
        self.try_state(bot_id).await.map_err(|error| error.message)
    }

    /// [`Self::state`] with the reason a refusal carries.
    pub async fn try_state(&self, bot_id: &str) -> Result<BotSessionState, BotSessionFailure> {
        self.inner.current_state(bot_id, true).await
    }

    /// [`Self::state`] for routine admission: never resolves the Bot's default model.
    pub async fn routine_state(&self, bot_id: &str) -> Result<BotSessionState, String> {
        self.inner.current_state(bot_id, false).await.map_err(|error| error.message)
    }

    /// Why this Bot's interrupted turn may not resume, after a Resume was refused for it.
    pub fn blocked(&self, bot_id: &str) -> Option<String> {
        lock(&self.inner.blocked).get(bot_id).cloned()
    }

    /// Startup: finish deletes a crash cut short, remove sessions of Bots that no longer exist, and
    /// report Bots with interrupted turns. Never runs a provider request.
    pub async fn initialize(&self) -> Result<BotSessionInitReport, String> {
        let mut report = BotSessionInitReport::default();
        for bot_id in read_pending_deletes(&self.inner.pending_deletes)? {
            if let Err(error) = self.delete_bot(&bot_id).await {
                self.inner.report(&bot_id, &error);
            }
        }
        if let Some(ref known_fn) = self.inner.known_bot_ids {
            let known = known_fn().await?;
            report.swept_orphans = self.inner.host.sweep_orphans(&known).await.map_err(|e| e.to_string())?;
        }
        for interrupted in self.inner.host.interrupted_bots().await.map_err(|e| e.to_string())? {
            match self.inner.publish_current(&interrupted.bot_id).await {
                Ok(_) => report.interrupted_bots.push(interrupted.bot_id),
                Err(error) => self.inner.report(&interrupted.bot_id, &error.message),
            }
        }
        Ok(report)
    }

    /// Look up the submission id previously accepted for `(bot_id, request_id)`, if any.
    pub async fn submission_for_request(&self, bot_id: &str, request_id: &str) -> Result<Option<String>, String> {
        let _lane = self.inner.lane(bot_id).await;
        let conversation = self.conversation(bot_id).await?;
        let record = conversation.submission_by_request(request_id).map_err(|e| e.to_string())?;
        Ok(record.map(|record| record.id.to_string()))
    }

    /// Watch one durable tool task until it can no longer run. `false` when that was never seen: the
    /// wait was aborted, the Bot was deleted, or its session closed. Never resumes anything, and leaves
    /// a damaged session's notice for the next real open.
    pub async fn await_message_task_settlement(
        &self,
        bot_id: &str,
        task_id: &str,
        signal: BotSignal,
    ) -> Result<bool, String> {
        if signal.aborted() || self.inner.is_deleted(bot_id) {
            return Ok(false);
        }
        let Some(task_id) = parse_submission_id(task_id) else { return Ok(false) };
        let conversation = self.inner.host.peek(bot_id).await.map_err(|e| e.to_string())?;
        let mut changes = conversation.changes();
        loop {
            if !conversation.pending_tool_task_ids().map_err(|e| e.to_string())?.contains(&task_id) {
                return Ok(true);
            }
            if signal.aborted() || self.inner.is_deleted(bot_id) || conversation.is_closed() {
                return Ok(false);
            }
            tokio::select! {
                () = signal.cancelled() => return Ok(false),
                change = changes.recv() => {
                    if matches!(change, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        return Ok(false);
                    }
                }
            }
        }
    }

    /// Append a transcript entry without starting the Bot: safe while it is paused or interrupted.
    /// With `dedup_key` (or `data.effectId`) the entry is written once, also across restarts; returns
    /// whether this call wrote it. Stays outside the Bot's lane, because the command holding it may be
    /// waiting for this entry.
    pub async fn append_entry(
        &self,
        bot_id: &str,
        kind: &str,
        data: Option<Value>,
        dedup_key: Option<&str>,
    ) -> Result<bool, String> {
        let conversation = self.conversation(bot_id).await?;
        let mut data = data;
        if let Some(key) = dedup_key {
            let entry = data.get_or_insert_with(|| json!({}));
            let Some(entry) = entry.as_object_mut() else {
                return Err("An entry written once needs object data.".to_owned());
            };
            entry.insert("effectId".to_owned(), json!(key));
        }
        self.inner.assert_open(bot_id).map_err(|error| error.message)?;
        let effect_id = data.as_ref().and_then(|data| data.get("effectId")).and_then(Value::as_str).map(str::to_owned);
        match effect_id {
            Some(id) => conversation.append_entry_for_effect(&id, kind, data).map_err(|e| e.to_string()),
            None => conversation.append_entry(kind, data, Vec::new()).map(|_| true).map_err(|e| e.to_string()),
        }
    }

    /// Keep a submission's answer for audit but hide it from the chat, preview and unread.
    pub async fn mark_silent(&self, bot_id: &str, submission_id: &str) -> Result<(), String> {
        let mut notice = json!({ "notice": "silent", "submissionId": submission_id });
        if let Some(id) = parse_submission_id(submission_id)
            && let Ok(conv) = self.inner.host.peek(bot_id).await
            && let Ok(Some(record)) = conv.submission_by_id(id)
            && let Some(entry_id) = record.entry
        {
            notice["entryId"] = json!(entry_id.to_string());
        }
        self.append_entry(bot_id, BOT_NOTICE_ENTRY_KIND, Some(notice), None).await.map(|_| ())
    }

    /// Atomically consume a durable `routine_no_update` marker for `request_id` (one-shot across restarts).
    pub async fn consume_routine_no_update(&self, bot_id: &str, request_id: &str) -> Result<bool, String> {
        if self.inner.is_deleted(bot_id) || request_id.is_empty() {
            return Ok(false);
        }
        let conversation = self.conversation(bot_id).await?;
        crate::bot_proactive_tools::consume_routine_no_update_in_conversation(&conversation, request_id)
    }

    /// Does `work` for an input that is about to be sent. A Stop of the Bot or the input's own `stop` ends
    /// it as they end the send.
    ///
    /// # Errors
    /// What `work` fails with, or [`SEND_STOPPED`].
    pub async fn before_sending<T>(
        &self,
        bot_id: &str,
        stop: Option<BotSignal>,
        work: impl Future<Output = Result<T, BotSessionFailure>>,
    ) -> Result<T, BotSessionFailure> {
        unless_stopped(&self.inner.stops_sending(bot_id, stop), work).await
    }

    /// Waits for what a claim for `bot_id` reads, for a caller that claims before it sends. A Stop of the
    /// Bot or `stop` ends the wait.
    ///
    /// # Errors
    /// Why the Bot can't take the input, or [`SEND_STOPPED`].
    pub async fn prepare_claim(
        &self,
        bot_id: &str,
        connector_server_id: Option<String>,
        stop: BotSignal,
    ) -> Result<(), BotSessionFailure> {
        let Some(execution) = self.inner.hooks.execution.clone() else { return Ok(()) };
        let stop = self.inner.stops_sending(bot_id, Some(stop));
        execution.prepare(bot_id, connector_server_id, stop).await
    }

    /// Submit an input message to `bot_id`.
    pub async fn send(&self, bot_id: &str, input: BotSendInput) -> Result<BotSendResult, String> {
        self.try_send(bot_id, input).await.map_err(|error| error.message)
    }

    /// [`Self::send`] with the reason a refusal carries.
    pub async fn try_send(&self, bot_id: &str, input: BotSendInput) -> Result<BotSendResult, BotSessionFailure> {
        use BotSessionErrorReason as Reason;
        let inner = &self.inner;
        check_provenance(bot_id, &input)?;
        let peer = verified_peer(bot_id, &input, inner.hooks.execution.is_some())?;
        let releases_claim = input.routine_origin.is_none() && peer.is_none();
        let mut input = input;
        let stop = inner.stops_sending(bot_id, input.stop.take());
        let _lane = unless_stopped(&stop, async { Ok(inner.lane(bot_id).await) }).await?;
        let conversation = inner.open(bot_id).await?;
        if inner.hooks.execution.is_some() && input.when_busy.as_deref() == Some("steer") {
            // Each message is bound to its own model choice, so it can't join a turn that is bound to
            // another. Electron refuses it here; the message goes next instead.
            input.when_busy = Some("followUp".to_owned());
        }
        if (input.hidden || input.quiet || input.routine_label.is_some()) && input.request_id.is_none() {
            // The notice that hides or labels an input names it by request id.
            input.request_id = Some(uuid::Uuid::new_v4().to_string());
        }
        if inner.hooks.execution.is_some() && input.request_id.is_none() {
            input.request_id = Some(uuid::Uuid::new_v4().to_string());
        }
        if let Some(request_id) = input.request_id.as_deref()
            && let Some(existing) = conversation.submission_by_request(request_id).map_err(BotSessionFailure::plain)?
        {
            // Before any refusal, so a redelivered request still reports its submission.
            return Ok(BotSendResult { submission_id: existing.id.to_string(), deduped: true });
        }
        let assert_current = || match (&input.bot_message, &peer) {
            (_, Some(peer)) => (peer.assert_current)().map_err(BotSessionFailure::plain),
            (Some(message), _) if i64::try_from(message.deadline).is_ok_and(|deadline| deadline <= (inner.now)()) => {
                Err(BotSessionFailure::with(Reason::Unavailable, "This Bot message expired."))
            }
            _ => Ok(()),
        };
        assert_current()?;
        inner.assert_not_paused(bot_id)?;
        if let Some(spending_refusal) = &inner.hooks.spending_refusal
            && let Some(refusal) = spending_refusal(bot_id.to_owned()).await.map_err(BotSessionFailure::plain)?
        {
            return Err(BotSessionFailure::with(Reason::SpendingLimit, refusal));
        }

        let resolve_default = inner.hooks.execution.is_none();
        let before = inner.current_state(bot_id, resolve_default).await?;
        let unattended = input.if_not_interrupted
            || peer.is_some()
            || input.routine_origin.is_some()
            || bot_turn_of_request(input.request_id.as_deref()).routine;
        if unattended && matches!(before, BotSessionState::Interrupted { .. }) {
            return Err(BotSessionFailure::of(Reason::BotPaused));
        }
        if input.idle_only && before != BotSessionState::Idle {
            return Err(BotSessionFailure::of(Reason::BotBusy));
        }
        let mut execution_claim_id: Option<String> = None;
        let model = if let Some(execution) = inner.hooks.execution.clone() {
            let admitted = match execution.admit(bot_id, &input, &conversation, stop.clone()).await {
                Ok(admitted) => admitted,
                Err(error) => {
                    if releases_claim {
                        let _ = execution.release_unsubmitted(bot_id, input.request_id.as_deref()).await;
                    }
                    return Err(error);
                }
            };
            let prepared = inner.prepare_run_with_model(bot_id, &conversation, admitted.model.clone());
            if let Err(error) = unless_stopped(&stop, prepared).await {
                if releases_claim {
                    let _ = execution.release_unsubmitted(bot_id, input.request_id.as_deref()).await;
                }
                return Err(error);
            }
            execution_claim_id = Some(admitted.claim_id);
            admitted.model
        } else {
            unless_stopped(&stop, inner.prepare_to_run(bot_id, &conversation)).await?
        };
        if let BotSessionState::Interrupted { submission_id } = &before
            && let Err(error) = inner.dismiss_interrupted_with_execution(bot_id, &conversation, submission_id).await
        {
            if execution_claim_id.is_some()
                && releases_claim
                && let Some(execution) = &inner.hooks.execution
            {
                let _ = execution.release_unsubmitted(bot_id, input.request_id.as_deref()).await;
            }
            return Err(error);
        }
        if let (Some(label), Some(request_id)) = (&input.routine_label, &input.request_id) {
            write_notice(&conversation, json!({ "notice": "routine", "label": label, "requestId": request_id }))?;
        }
        if let (true, Some(request_id)) = (input.hidden, &input.request_id) {
            write_notice(&conversation, json!({ "notice": "hidden_input", "requestId": request_id }))?;
        }
        assert_current()?;
        if let (Some(message), Some(request_id)) = (&input.bot_message, &input.request_id) {
            let mut notice = serde_json::to_value(message).map_err(BotSessionFailure::plain)?;
            if let Some(notice) = notice.as_object_mut() {
                notice.insert("notice".to_owned(), json!("bot_message"));
                notice.insert("requestId".to_owned(), json!(request_id));
                notice.insert("effectId".to_owned(), json!(format!("bot-message-notice:{request_id}")));
            }
            conversation
                .append_entry_for_effect(
                    &format!("bot-message-notice:{request_id}"),
                    BOT_NOTICE_ENTRY_KIND,
                    Some(notice),
                )
                .map_err(BotSessionFailure::plain)?;
        }

        let (kind, data) = input_entry(&input, peer.as_ref(), execution_claim_id.as_deref())?;
        let mut submit = SubmitInput::input(String::new()).with_entry(kind, Some(data));
        submit.content = input.content();
        submit.request_id.clone_from(&input.request_id);
        // `reject` closes the gap between the idle check above and this admission.
        submit.when_busy = if input.idle_only {
            Some("reject".to_owned())
        } else {
            input.when_busy.clone().or(Some("followUp".to_owned()))
        };
        inner.assert_open(bot_id)?;
        let handle = match conversation.submit(submit).await {
            Ok(handle) => handle,
            Err(error) => {
                if execution_claim_id.is_some()
                    && releases_claim
                    && let Some(execution) = &inner.hooks.execution
                {
                    let _ = execution.release_unsubmitted(bot_id, input.request_id.as_deref()).await;
                }
                return Err(match error {
                    DurableError::Busy => BotSessionFailure::of(Reason::ConversationBusy),
                    error => BotSessionFailure::plain(error),
                });
            }
        };
        if let (Some(claim_id), Some(execution)) = (&execution_claim_id, &inner.hooks.execution) {
            let submission_id = handle.record.id.to_string();
            execution
                .record_submission(bot_id, &conversation, claim_id, input.request_id.as_deref(), &submission_id)
                .await
                .map_err(BotSessionFailure::plain)?;
        }
        if let (true, Some(request_id)) = (input.hidden || input.quiet, &input.request_id) {
            lock(&inner.quiet_inputs).entry(bot_id.to_owned()).or_default().insert(request_id.clone());
        }
        let joins_running_turn =
            input.when_busy.as_deref() == Some("steer") && matches!(before, BotSessionState::Running { .. });
        let persons_own = !input.hidden
            && !joins_running_turn
            && peer.is_none()
            && input.routine_label.is_none()
            && !input.request_id.as_deref().is_some_and(|id| id.starts_with("tg:") || inner.is_quiet(bot_id, id));
        if let (true, Some(on_person_message)) = (persons_own, &inner.hooks.on_person_message) {
            on_person_message(bot_id, &model);
        }
        inner.host.touch(bot_id).map_err(BotSessionFailure::plain)?;
        inner.publish_current(bot_id).await?;
        Ok(BotSendResult { submission_id: handle.record.id.to_string(), deduped: handle.deduped })
    }

    /// Wait for a submission's answer. Never starts a paused Bot: a turn that is interrupted, or
    /// becomes so when the app quits, reports `Interrupted`. `Err` only when `signal` aborted the wait
    /// or the Bot could not be opened.
    pub async fn reply_outcome(
        &self,
        bot_id: &str,
        submission_id: &str,
        signal: BotSignal,
    ) -> Result<BotReplyOutcome, String> {
        let inner = &self.inner;
        if inner.is_deleted(bot_id) {
            return Ok(BotReplyOutcome::Interrupted { settled: true });
        }
        let failed = |error: &str| Ok(BotReplyOutcome::Failed { error: error.to_owned(), reason: None, detail: None });
        let conversation = match self.conversation(bot_id).await {
            Ok(conversation) => conversation,
            Err(error) if error.starts_with("Storage error:") => return failed(REPLY_LOST_MESSAGE),
            Err(error) => return Err(error),
        };
        let Some(id) = parse_submission_id(submission_id) else {
            return failed("This reply is no longer tracked.");
        };
        let exists = match conversation.submission_by_id(id) {
            Ok(record) => record.is_some(),
            Err(DurableError::Storage(_)) => return failed(REPLY_LOST_MESSAGE),
            Err(error) => return Err(error.to_string()),
        };
        if !exists {
            return failed("This reply is no longer tracked.");
        }
        let was_running = !conversation.running_inputs().is_empty();
        let settled = tokio::select! {
            () = signal.cancelled() => return Err("aborted".to_owned()),
            settled = conversation.settled(id) => settled,
        };
        if inner.is_deleted(bot_id) {
            return Ok(BotReplyOutcome::Interrupted { settled: true });
        }
        // A session that failed, or closed under this wait, is read back once from what was committed.
        let (conversation, record) = match settled {
            Ok(Some(record)) => (conversation, record),
            Ok(None) | Err(_) if inner.is_shut_down() => return Ok(BotReplyOutcome::Interrupted { settled: false }),
            Ok(None) | Err(_) => {
                let Ok(reopened) = inner.host.peek(bot_id).await else { return failed(REPLY_LOST_MESSAGE) };
                match reopened.submission_by_id(id) {
                    Ok(Some(record)) => (reopened, record),
                    _ => return failed(REPLY_LOST_MESSAGE),
                }
            }
        };
        match record.status.as_str() {
            "done" => {
                let answer = record.answer.map(|id| conversation.entry_by_id(id)).transpose();
                let answer = match answer {
                    Ok(answer) => answer.flatten(),
                    // A storage failure after the settlement committed can fail the read-back on the
                    // old session: reopen from disk once and deliver the answer that was saved.
                    Err(_) => match inner.host.peek(bot_id).await {
                        Ok(reopened) => match reopened.submission_by_id(id) {
                            Ok(Some(settled)) if settled.status == "done" => settled
                                .answer
                                .map(|answer_id| reopened.entry_by_id(answer_id))
                                .transpose()
                                .ok()
                                .flatten()
                                .flatten(),
                            _ => None,
                        },
                        Err(_) => None,
                    },
                };
                Ok(BotReplyOutcome::Completed { text: assistant_text(answer.as_ref().and_then(|e| e.model.first())) })
            }
            "unanswered" if record.reason.as_deref() == Some("aborted") => {
                Ok(BotReplyOutcome::Interrupted { settled: true })
            }
            "unanswered" => Ok(BotReplyOutcome::Failed {
                error: record.reason.clone().unwrap_or_else(|| "The reply failed.".to_owned()),
                reason: record.reason,
                detail: record.detail.filter(|detail| !detail.trim().is_empty()),
            }),
            // The answer entry commits before settlement; a storage failure on the settlement
            // write still leaves the answer on disk, so read it back instead of reporting it lost.
            _ if record.status == "placed" => {
                if let Some(text) = committed_answer_text(&conversation, &record) {
                    return Ok(BotReplyOutcome::Completed { text });
                }
                if was_running && conversation.last_failure().is_some() && !inner.is_shut_down() {
                    return failed(REPLY_LOST_MESSAGE);
                }
                Ok(BotReplyOutcome::Interrupted { settled: false })
            }
            // The run ended under this wait because its answer could not be saved. Say so, rather than
            // leave whoever asked waiting for a Resume.
            _ if was_running && conversation.last_failure().is_some() && !inner.is_shut_down() => {
                failed(REPLY_LOST_MESSAGE)
            }
            _ => Ok(BotReplyOutcome::Interrupted { settled: false }),
        }
    }

    /// Wait until `submission_id` has ended for good. An interrupted turn is an error, since only a
    /// Resume can end it; see [`Self::reply_outcome`] for the answer itself.
    pub async fn await_reply(&self, bot_id: &str, submission_id: &str, signal: BotSignal) -> Result<(), String> {
        match self.reply_outcome(bot_id, submission_id, signal).await? {
            BotReplyOutcome::Interrupted { settled: false } => Err("interrupted".to_owned()),
            _ => Ok(()),
        }
    }

    /// Where one accepted input stands. Never resumes anything.
    pub async fn inspect_linked_work(
        &self,
        bot_id: &str,
        submission_id: &str,
    ) -> Result<BotLinkedWorkInspection, String> {
        let conversation = self.conversation(bot_id).await?;
        inspect_linked_bot_work(&conversation, submission_id).map_err(|e| e.to_string())
    }

    /// The original input or final answer of one accepted input.
    pub async fn read_linked_work_evidence(
        &self,
        bot_id: &str,
        submission_id: &str,
        kind: LinkedWorkEvidenceKind,
    ) -> Result<Option<BotLinkedWorkEvidence>, String> {
        let conversation = self.conversation(bot_id).await?;
        read_linked_bot_work_evidence(&conversation, submission_id, kind).map_err(|e| e.to_string())
    }

    /// Withdraw one waiting message before its turn starts. With `person_only`, a routine's input, the
    /// self-intro, another Bot's message, or an id this Bot does not hold is `Gone`.
    pub async fn withdraw(
        &self,
        bot_id: &str,
        submission_id: &str,
        person_only: bool,
    ) -> Result<BotWithdrawResult, String> {
        self.try_withdraw(bot_id, submission_id, person_only).await.map_err(|error| error.message)
    }

    /// [`Self::withdraw`] with the reason a refusal carries.
    pub async fn try_withdraw(
        &self,
        bot_id: &str,
        submission_id: &str,
        person_only: bool,
    ) -> Result<BotWithdrawResult, BotSessionFailure> {
        let _lane = self.inner.lane(bot_id).await;
        let Some(id) = parse_submission_id(submission_id) else { return Ok(BotWithdrawResult::Gone) };
        let conversation = self.try_conversation(bot_id).await?;
        let record = conversation.submission_by_id(id).map_err(BotSessionFailure::plain)?;
        if person_only && record.is_none_or(|record| self.inner.is_quiet_record(bot_id, &record)) {
            return Ok(BotWithdrawResult::Gone);
        }
        Ok(match conversation.withdraw_submission(id).map_err(BotSessionFailure::plain)? {
            WithdrawOutcome::Withdrawn => BotWithdrawResult::Withdrawn,
            WithdrawOutcome::AlreadyPlaced => BotWithdrawResult::Started,
            WithdrawOutcome::Settled | WithdrawOutcome::NotFound => BotWithdrawResult::Gone,
        })
    }

    /// Start a durable compaction task for `bot_id`. Refuses while the Bot is paused.
    pub async fn compact(&self, bot_id: &str) -> Result<u64, BotSessionFailure> {
        let _lane = self.inner.lane(bot_id).await;
        self.inner.assert_open(bot_id)?;
        if self.inner.pause_store.get(bot_id).map_err(BotSessionFailure::plain)?.is_some() {
            return Err(BotSessionFailure::of(BotSessionErrorReason::PausedByPerson));
        }
        let conversation = self.conversation(bot_id).await.map_err(BotSessionFailure::plain)?;
        conversation.compact().map_err(BotSessionFailure::plain)
    }

    /// The one record of paused Bots. It keeps what it read, so a second store on the same file
    /// would miss every later pause.
    pub fn pause_store(&self) -> Arc<BotPauseStore> {
        Arc::clone(&self.inner.pause_store)
    }

    /// Pause `bot_id`. The first pause's time and origin stay. A running turn is closed and left
    /// interrupted. Once the pause is recorded nothing below can undo or hide it, so a close that
    /// fails is reported, not returned.
    pub async fn pause(&self, bot_id: &str, by: BotPauseOrigin) -> Result<(), String> {
        self.try_pause(bot_id, by).await.map_err(|error| error.message)
    }

    /// [`Self::pause`] with the reason a refusal carries.
    pub async fn try_pause(&self, bot_id: &str, by: BotPauseOrigin) -> Result<(), BotSessionFailure> {
        let inner = &self.inner;
        inner.stop_sending(bot_id);
        let _lane = inner.lane(bot_id).await;
        inner.assert_open(bot_id)?;
        inner.pause_store.pause(bot_id, by).map_err(BotSessionFailure::plain)?;
        if let Some(on_paused) = &inner.hooks.on_paused {
            on_paused(bot_id);
        }
        match inner.unfinished(bot_id).await {
            Ok(Some(BotSessionState::Running { .. })) => {
                match inner.host.suspend(bot_id, inner.hooks.suspend_timeout_ms).await {
                    Ok(BotSuspendOutcome::TimedOut) => self.reopen_after_suspend(bot_id),
                    // Reopened: the closed turn reads back as interrupted and nothing is scheduled.
                    Ok(BotSuspendOutcome::Closed) => {
                        if let Err(error) = inner.host.inspect(bot_id).await {
                            inner.report(bot_id, &error.to_string());
                        }
                    }
                    Ok(_) => {}
                    Err(error) => inner.report(bot_id, &error.to_string()),
                }
            }
            Ok(_) => {}
            Err(error) => inner.report(bot_id, &error.message),
        }
        let reporter = self.clone();
        let on_error = inner
            .on_pause_error
            .clone()
            .unwrap_or_else(|| Arc::new(move |bot_id, error| reporter.inner.report(bot_id, error)));
        run_bot_pause_steps(bot_id, &inner.after_paused, on_error).await;
        inner.publish_current(bot_id).await?;
        Ok(())
    }

    /// A pause whose close outlived its bound: reopen once the close finishes (the host queues the open
    /// behind it) and publish the interrupted turn then.
    fn reopen_after_suspend(&self, bot_id: &str) {
        lock(&self.inner.suspending).insert(bot_id.to_owned());
        let service = self.clone();
        let bot_id = bot_id.to_owned();
        tokio::spawn(async move {
            let inner = &service.inner;
            let reopened = inner.host.inspect(&bot_id).await;
            lock(&inner.suspending).remove(&bot_id);
            if inner.is_deleted(&bot_id) || inner.is_shut_down() {
                return;
            }
            if let Err(error) = reopened {
                inner.report(&bot_id, &error.to_string());
            }
            if let Err(error) = inner.publish_current(&bot_id).await {
                inner.report(&bot_id, &error.message);
            }
        });
    }

    /// Unpause a paused Bot. An interrupted turn then waits for Resume as usual.
    pub async fn unpause(&self, bot_id: &str) -> Result<bool, String> {
        self.try_unpause(bot_id).await.map_err(|error| error.message)
    }

    /// [`Self::unpause`] with the reason a refusal carries.
    pub async fn try_unpause(&self, bot_id: &str) -> Result<bool, BotSessionFailure> {
        let record = {
            let _lane = self.inner.lane(bot_id).await;
            let record = self.inner.pause_store.unpause(bot_id).map_err(BotSessionFailure::plain)?;
            self.inner.publish_current(bot_id).await?;
            record
        };
        // Outside the lane: the hook may send to or append to this Bot.
        let cleared = record.is_some();
        if let (Some(record), Some(on_unpaused)) = (record, &self.inner.hooks.on_unpaused)
            && let Err(error) = on_unpaused(bot_id.to_owned(), record).await
        {
            self.inner.report(bot_id, &error);
        }
        Ok(cleared)
    }

    /// Resume an interrupted Bot. With `operation_id`, a repeated action never resumes twice, also
    /// across restarts; a refusal while paused does not use the id up.
    pub async fn resume_with_options(
        &self,
        bot_id: &str,
        operation_id: Option<&str>,
        options: Option<&BotResumeOperationOptions>,
    ) -> Result<BotResumeResult, String> {
        self.try_resume_with_options(bot_id, operation_id, options).await.map_err(|error| error.message)
    }

    /// [`Self::resume_with_options`] with the reason a refusal carries.
    pub async fn try_resume_with_options(
        &self,
        bot_id: &str,
        operation_id: Option<&str>,
        options: Option<&BotResumeOperationOptions>,
    ) -> Result<BotResumeResult, BotSessionFailure> {
        self.try_resume_with_options_automatic(bot_id, operation_id, options, false).await
    }

    /// [`Self::try_resume_with_options`] with the TS automatic flag (quiet retry keeps the
    /// blocked reply's helper deadline and does not call `resumed`).
    pub async fn try_resume_with_options_automatic(
        &self,
        bot_id: &str,
        operation_id: Option<&str>,
        options: Option<&BotResumeOperationOptions>,
        automatic: bool,
    ) -> Result<BotResumeResult, BotSessionFailure> {
        let inner = &self.inner;
        let _lane = inner.lane(bot_id).await;
        let conversation = self.try_conversation(bot_id).await?;
        // Read past the pause: the receipt names the turn this decision was about.
        let inspection = inner.host.inspect(bot_id).await.map_err(BotSessionFailure::plain)?;
        let interrupted = match unfinished(&inspection) {
            Some(BotSessionState::Interrupted { submission_id }) => Some(submission_id),
            _ => None,
        };
        match operation_id {
            Some(id) => {
                let now = (inner.now)();
                let source = interrupted.as_deref();
                let mut refusal = None;
                let eligible =
                    || inner.assert_not_paused(bot_id).map_err(|error| refusal.insert(error).message.clone());
                let outcome = consume_bot_resume_operation(&conversation, id, options, source, now, Some(eligible));
                // A decision that could not be recorded refuses before anything runs.
                let outcome = outcome.map_err(|message| {
                    refusal.unwrap_or_else(|| BotSessionFailure::with(BotSessionErrorReason::ModelError, message))
                })?;
                if outcome == BotResumeOperationOutcome::Replayed {
                    return Ok(BotResumeResult { resumed: false, replayed: true, blocked: None });
                }
            }
            None => inner.assert_not_paused(bot_id)?,
        }
        if interrupted.is_none() {
            return Ok(BotResumeResult { resumed: false, replayed: false, blocked: None });
        }
        if let Some(execution) = inner.hooks.execution.clone() {
            let Some(submission_id) = interrupted.as_deref() else {
                return Ok(BotResumeResult { resumed: false, replayed: false, blocked: None });
            };
            if let Some(readmit) = &inner.hooks.readmit
                && let Err(reason) = readmit(bot_id.to_owned()).await
            {
                lock(&inner.blocked).insert(bot_id.to_owned(), reason.clone());
                inner.publish_current(bot_id).await?;
                return Ok(BotResumeResult { resumed: false, replayed: false, blocked: Some(reason) });
            }
            let model = execution
                .prepare_resume(bot_id, &conversation, submission_id, operation_id, options, automatic)
                .await?;
            lock(&inner.blocked).remove(bot_id);
            inner.prepare_run_with_model(bot_id, &conversation, model).await?;
            inner.assert_open(bot_id)?;
            let opened = inner.host.open(bot_id).await.map_err(BotSessionFailure::plain)?;
            opened.harness.resume().await.map_err(BotSessionFailure::plain)?;
            if let Some(on_resumed) = &inner.hooks.on_resumed {
                on_resumed(bot_id);
            }
            inner.host.touch(bot_id).map_err(BotSessionFailure::plain)?;
            inner.publish_current(bot_id).await?;
            return Ok(BotResumeResult { resumed: true, replayed: false, blocked: None });
        }
        if let Some(readmit) = &inner.hooks.readmit
            && let Err(reason) = readmit(bot_id.to_owned()).await
        {
            lock(&inner.blocked).insert(bot_id.to_owned(), reason.clone());
            inner.publish_current(bot_id).await?;
            return Ok(BotResumeResult { resumed: false, replayed: false, blocked: Some(reason) });
        }
        lock(&inner.blocked).remove(bot_id);
        let stop = inner.stops_sending(bot_id, None);
        let prepared = unless_stopped(&stop, inner.prepare_to_run(bot_id, &conversation)).await;
        if stop.aborted() {
            return Ok(BotResumeResult { resumed: false, replayed: false, blocked: None });
        }
        let _ = prepared?;
        inner.assert_open(bot_id)?;
        let opened = inner.host.open(bot_id).await.map_err(BotSessionFailure::plain)?;
        opened.harness.resume().await.map_err(BotSessionFailure::plain)?;
        if let Some(on_resumed) = &inner.hooks.on_resumed {
            on_resumed(bot_id);
        }
        inner.host.touch(bot_id).map_err(BotSessionFailure::plain)?;
        inner.publish_current(bot_id).await?;
        Ok(BotResumeResult { resumed: true, replayed: false, blocked: None })
    }

    /// Resume an interrupted Bot. Refuses while paused.
    pub async fn resume(&self, bot_id: &str) -> Result<(), String> {
        let _ = self.resume_with_options(bot_id, None, None).await?;
        Ok(())
    }

    /// Dismiss an interrupted turn on `bot_id`, calling `on_stopped` once after settling
    /// and never on a no-op. Refuses while paused.
    pub async fn dismiss_with_callback<F>(&self, bot_id: &str, on_stopped: Option<F>) -> Result<bool, String>
    where
        F: FnOnce(),
    {
        let inner = &self.inner;
        let _lane = inner.lane(bot_id).await;
        self.dismiss_locked(bot_id, on_stopped).await.map(|(dismissed, _)| dismissed).map_err(|error| error.message)
    }

    async fn dismiss_locked<F: FnOnce()>(
        &self,
        bot_id: &str,
        on_stopped: Option<F>,
    ) -> Outcome<(bool, BotSessionState)> {
        let inner = &self.inner;
        inner.assert_not_paused(bot_id)?;
        // Opened first: the turn may have been interrupted by an earlier run of the app.
        let conversation = inner.open(bot_id).await?;
        let before = inner.current_state(bot_id, inner.hooks.execution.is_none()).await?;
        let BotSessionState::Interrupted { submission_id } = &before else { return Ok((false, before)) };
        inner.dismiss_interrupted_with_execution(bot_id, &conversation, submission_id).await?;
        if let Some(on_stopped) = on_stopped {
            on_stopped();
        }
        if let Some(on_stopped) = &inner.hooks.on_stopped {
            on_stopped(bot_id);
        }
        Ok((true, inner.publish_current(bot_id).await?))
    }

    /// Dismiss an interrupted turn on `bot_id`. Refuses while paused.
    pub async fn dismiss(&self, bot_id: &str) -> Result<(), String> {
        let _ = self.dismiss_with_callback::<fn()>(bot_id, None).await?;
        Ok(())
    }

    /// [`Self::dismiss`] for one person action: repeating `request_id` answers with the first outcome
    /// instead of dismissing a later turn.
    pub async fn dismiss_request(&self, bot_id: &str, request_id: &str) -> Result<BotSessionState, String> {
        self.try_dismiss_request(bot_id, request_id).await.map_err(|error| error.message)
    }

    /// [`Self::dismiss_request`] with the reason a refusal carries.
    pub async fn try_dismiss_request(
        &self,
        bot_id: &str,
        request_id: &str,
    ) -> Result<BotSessionState, BotSessionFailure> {
        let key = format!("dismiss:{bot_id}:{request_id}");
        let _lane = self.inner.lane(bot_id).await;
        if let Some((_, state)) = lock(&self.inner.answered).iter().find(|(known, _)| *known == key) {
            return Ok(state.clone());
        }
        let (_, state) = self.dismiss_locked::<fn()>(bot_id, None).await?;
        let mut answered = lock(&self.inner.answered);
        answered.push((key, state.clone()));
        if answered.len() > REQUEST_MEMORY {
            answered.remove(0);
        }
        Ok(state)
    }

    /// Delete `bot_id` and everything it owns. The intent is saved before the first destructive step,
    /// so a delete a crash or a failed step cut short is finished at the next start, and the Bot never
    /// opens again meanwhile.
    pub async fn delete_bot(&self, bot_id: &str) -> Result<(), String> {
        let inner = &self.inner;
        inner.stop_sending(bot_id);
        let _lane = inner.lane(bot_id).await;
        if inner.is_shut_down() {
            return Err("The Bot runtime is shutting down.".to_owned());
        }
        crate::harness_host::assert_bot_id(bot_id).map_err(|e| e.to_string())?;
        lock(&inner.deleted).insert(bot_id.to_owned());
        lock(&inner.blocked).remove(bot_id);
        inner.record_pending_delete(bot_id, true).await.map_err(|error| error.message)?;
        if let Some(before_delete) = &inner.hooks.before_delete {
            before_delete(bot_id.to_owned()).await?;
        }
        inner.host.destroy(bot_id).await.map_err(|e| e.to_string())?;
        inner.pause_store.forget_bot(bot_id).map_err(|e| e.to_string())?;
        inner.run_access.clear_bot(bot_id);
        lock(&inner.quiet_inputs).remove(bot_id);
        for effect in &inner.delete_effects {
            effect(bot_id.to_owned()).await?;
        }
        inner.record_pending_delete(bot_id, false).await.map_err(|error| error.message)?;
        if let Some(ref cb) = inner.on_deleted {
            cb(bot_id);
        }
        Ok(())
    }

    /// Subset of `request_ids` that are not the person's own messages: routines, other Bots, the
    /// self-intro, and anything sent quietly. Known from the durable id, so it survives a restart.
    pub fn quiet_inputs(&self, bot_id: &str, request_ids: &[String]) -> HashSet<String> {
        request_ids.iter().filter(|id| self.inner.is_quiet(bot_id, id)).cloned().collect()
    }

    /// Whether each accepted input is something other than the person's own message (`true`), by
    /// submission id. An id this Bot does not hold is left out, so a caller can fail closed on it.
    pub async fn quiet_submissions(
        &self,
        bot_id: &str,
        submission_ids: &[String],
    ) -> Result<HashMap<String, bool>, BotSessionFailure> {
        if submission_ids.is_empty() || self.inner.is_deleted(bot_id) {
            return Ok(HashMap::new());
        }
        let conversation = self.inner.host.peek(bot_id).await.map_err(BotSessionFailure::plain)?;
        let mut answers = HashMap::new();
        for submission_id in submission_ids {
            let Some(id) = parse_submission_id(submission_id) else { continue };
            if let Some(record) = conversation.submission_by_id(id).map_err(BotSessionFailure::plain)? {
                answers.insert(submission_id.clone(), self.inner.is_quiet_record(bot_id, &record));
            }
        }
        Ok(answers)
    }

    /// The person's own inputs the Bot is working on, by the transcript entry each was placed as.
    pub async fn placed_submissions(&self, bot_id: &str) -> Result<HashMap<String, String>, String> {
        self.try_placed_submissions(bot_id).await.map_err(|error| error.message)
    }

    /// [`Self::placed_submissions`] with the reason a refusal carries.
    pub async fn try_placed_submissions(&self, bot_id: &str) -> Result<HashMap<String, String>, BotSessionFailure> {
        if self.inner.is_deleted(bot_id) {
            return Ok(HashMap::new());
        }
        let conversation = self.inner.host.peek(bot_id).await.map_err(BotSessionFailure::plain)?;
        let mut placed = HashMap::new();
        for id in conversation.placed_inputs().map_err(BotSessionFailure::plain)? {
            if let Some(record) = conversation.submission_by_id(id).map_err(BotSessionFailure::plain)?
                && let Some(entry) = record.entry
                && !self.inner.is_quiet_record(bot_id, &record)
            {
                placed.insert(entry.to_string(), record.id.to_string());
            }
        }
        Ok(placed)
    }

    /// Whether a failed routine request may be sent again: it was given up, and it never got as far as
    /// asking for a tool, so nothing it did can happen twice. Anything unknown is `false`.
    pub async fn can_retry_routine_request(&self, bot_id: &str, request_id: &str) -> bool {
        let _lane = self.inner.lane(bot_id).await;
        let Ok(conversation) = self.inner.open(bot_id).await else { return false };
        matches!(
            conversation.submission_by_request(request_id),
            Ok(Some(record)) if record.sub_type == "input" && record.status == "unanswered" && !record.tools_started
        )
    }

    /// Execution Resume status (`executionResumeStatus`). Without an execution hook this is the
    /// default "no unknown cost".
    pub async fn try_execution_resume_status(
        &self,
        bot_id: &str,
    ) -> Result<BotExecutionResumeStatus, BotSessionFailure> {
        let Some(execution) = &self.inner.hooks.execution else {
            return Ok(BotExecutionResumeStatus::default());
        };
        let opened = self.inner.open(bot_id).await?;
        let before = self.inner.current_state(bot_id, false).await?;
        let _ = opened;
        let interrupted = match before {
            BotSessionState::Interrupted { submission_id } => Some(submission_id),
            _ => None,
        };
        execution.resume_status(bot_id, interrupted.as_deref()).await
    }

    /// [`Self::try_execution_resume_status`] with the plain failure message.
    pub async fn execution_resume_status(&self, bot_id: &str) -> Result<BotExecutionResumeStatus, String> {
        self.try_execution_resume_status(bot_id).await.map_err(|error| error.message)
    }

    /// Suspend a Bot's harness so a blocked turn stays interrupted until Resume (`executionBlocked`).
    pub async fn suspend_for_execution(&self, bot_id: &str) -> Result<(), String> {
        let inner = &self.inner;
        let timeout = inner.hooks.suspend_timeout_ms.unwrap_or(5_000);
        match inner.host.suspend(bot_id, Some(timeout)).await {
            Ok(_) => {}
            Err(error) => inner.report(bot_id, &error.to_string()),
        }
        if !inner.is_deleted(bot_id) && !inner.is_shut_down() {
            let _ = inner.host.open(bot_id).await;
            if let Err(error) = inner.publish_current(bot_id).await {
                inner.report(bot_id, &error.message);
            }
        }
        Ok(())
    }

    /// Shares the app's [`QuitFence`]. The first one stays.
    pub fn attach_quit_fence(&self, quit: QuitFence) {
        self.inner.quit.set(quit).ok();
    }

    pub(crate) fn downgrade(&self) -> WeakBotSessionService {
        WeakBotSessionService(Arc::downgrade(&self.inner))
    }

    /// Lets go of every open harness without closing it, as a crash would.
    pub fn abandon(&self) {
        self.inner.host.abandon();
    }

    /// Shut down all harnesses and release the profile lock.
    pub async fn shutdown(&self) -> Result<(), String> {
        self.inner.shut_down.store(true, Ordering::SeqCst);
        let sending: Vec<String> = lock(&self.inner.sending).keys().cloned().collect();
        sending.iter().for_each(|bot_id| self.inner.stop_sending(bot_id));
        self.inner.run_access.clear_all();
        self.inner.host.shutdown().await.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod protected_roots_tests {
    use super::*;

    #[test]
    fn install_bot_protected_roots_and_peer_ingress_detection() {
        let dir = tempfile::tempdir().unwrap();
        install_bot_protected_roots(&BotProtectedRoots {
            profile_dir: dir.path().join("profile"),
            config_dir: dir.path().join("config"),
            service_dir: dir.path().join("service"),
        });
        assert!(bot_protected_roots_installed());
        assert!(require_bot_protected_roots().is_ok());
        assert!(!bot_turn_is_peer_ingress(&[Some("desk-1".to_owned()), None]));
        assert!(bot_turn_is_peer_ingress(&[Some("bot:00112233-4455-4677-8899-aabbccddeeff".to_owned())]));
        assert!(bot_turn_is_peer_ingress(&[Some("botreply:00112233-4455-4677-8899-aabbccddeeff".to_owned())]));
    }
}
