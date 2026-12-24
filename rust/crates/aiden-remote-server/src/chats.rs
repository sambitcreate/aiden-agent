//! The phone's chat surface (`AidenRemoteChatService` in `main/services/aiden-remote-chats.ts`),
//! v0.1 slice: chat and message projections with their revision, the transcript-free summary
//! pages with signed cursors, the messages window, chat creation, and turn admission.
//!
//! Turns are admitted here and run by a [`TurnRunner`] (the app wires the chat orchestration);
//! their events reach the phone through the stream service.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_json::{JsString, Object, Value};
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::attachments::AttachmentStore;
use aiden_remote_host::operations::{ActionError, IdempotencyLedger, LedgerError, LedgerOptions, OperationScope};
use aiden_remote_host::ports::ModelsPort;
use aiden_remote_host::streams::{StreamOwner, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult, ServiceError};
use aiden_remote_proto::ErrorCode;
use aiden_shared::skill_provenance::{SkillInvocationError, SkillInvocationErrorCode};
use aiden_skills::SkillCatalogEntry;
use base64::Engine as _;
use hmac::{KeyInit as _, Mac as _};

use crate::http::is_safe_id;
use aiden_remote_host::chats::{
    RunTimes, SummarySignals, revision_matches, safe_summary_metadata, safe_summary_rows, summarize_safe_rows,
};
pub mod conditional;
pub use aiden_remote_host::chats::{
    bounded_scalar_prefix, chat_revision, iso_time, project_chat, project_chat_with, project_message,
    project_messages_window, project_messages_window_with,
};

/// `SUMMARY_CURSOR_TTL_MS`.
pub const SUMMARY_CURSOR_TTL_MS: i64 = 5 * 60_000;
/// `MAX_SUMMARY_SNAPSHOTS`.
pub const MAX_SUMMARY_SNAPSHOTS: usize = 16;
/// `AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_DEFAULT_LIMIT`.
pub const MESSAGES_WINDOW_DEFAULT_LIMIT: u32 = 50;
/// `AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT`.
pub const MESSAGES_WINDOW_MAX_LIMIT: u32 = 200;

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The chat store as this service reads and appends to it.
pub trait ChatBackend: Send + Sync {
    /// Index metadata of every chat (no transcripts).
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>>;
    /// Every chat's index metadata (any surface).
    fn list_all(&self) -> HostResult<Vec<Object>>;
    /// Regular chats, optionally in one workspace.
    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>>;
    /// One chat with its messages.
    fn get(&self, chat_id: &str) -> HostResult<Option<Object>>;
    /// A new empty chat.
    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object>;
    /// A new empty chat with the options a phone create carries (`reportAnalytics` false for an
    /// outside MCP app, `startedBy` for a lead chat). A backend without them keeps [`Self::create`].
    fn create_with(
        &self,
        workspace_id: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
        _options: &ChatCreateOptions,
    ) -> HostResult<Object> {
        self.create(workspace_id, provider_id, model)
    }
    /// Appends a message and records the chat's selection.
    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object>;
    /// Renames the chat only while `revision` still matches (`PATCH /chats/{id}`).
    fn rename(&self, _chat_id: &str, _title: &str, _revision: &str) -> HostResult<Object> {
        Err(unavailable_mutation())
    }
    /// Removes the chat only while `revision` still matches (`DELETE /chats/{id}`).
    fn remove(&self, _chat_id: &str, _revision: &str) -> HostResult<()> {
        Err(unavailable_mutation())
    }
    /// An image's stored bytes (`readImage(sha256, size)`), when the store keeps files.
    fn read_image(&self, _sha256: &str, _size: u64) -> HostResult<Option<Vec<u8>>> {
        Ok(None)
    }
    /// Appends a message and saves the chat's own thinking level with it (`None` clears it), in
    /// the message's own write, for an Agent Slider turn. Hosts wire the slider only when their
    /// store saves `thinkingLevel`, so a backend without it refuses rather than dropping it.
    fn append_with_thinking_level(
        &self,
        _chat_id: &str,
        _message: &Value,
        _provider_id: &str,
        _model: &str,
        _thinking_level: Option<&str>,
    ) -> HostResult<Object> {
        Err(unavailable_mutation())
    }
    /// Moves an empty chat to another workspace only while `revision` still matches
    /// (`moveEmptyToWorkspace`, `POST /chats/{id}/move`).
    fn move_empty(&self, _chat_id: &str, _workspace_id: &str, _revision: &str) -> HostResult<Object> {
        Err(unavailable_mutation())
    }
}

fn unavailable_mutation() -> HostError {
    HostError::service(ErrorCode::NotFound, "This Aiden chat cannot be changed.", 404)
}

/// `options.reportAnalytics` / `options.startedBy` on a create: an outside MCP app's chat is not
/// counted, and a lead chat's started chat records its lead.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatCreateOptions {
    /// `reportAnalytics !== false`.
    pub report_analytics: bool,
    /// `startedBy` (`ChatStartedByV1`).
    pub started_by: Option<Value>,
}

impl Default for ChatCreateOptions {
    fn default() -> Self {
        Self { report_analytics: true, started_by: None }
    }
}

/// `chatAudienceLead(audienceId)`: the lead chat of an internal `chat:<lead>` audience.
fn chat_audience_lead(audience_id: &str) -> Option<&str> {
    let lead = audience_id.strip_prefix("chat:")?;
    let valid = !lead.is_empty()
        && lead.len() <= 128
        && lead.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    valid.then_some(lead)
}

fn store_error(error: impl std::fmt::Display) -> HostError {
    HostError::msg(error.to_string())
}

impl ChatBackend for aiden_chats::store::ChatStore {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        aiden_chats::store::ChatStore::list_summary_metadata(self).map_err(store_error)
    }

    fn list_all(&self) -> HostResult<Vec<Object>> {
        self.list(None).map_err(store_error)
    }

    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        aiden_chats::store::ChatStore::list_regular(self, workspace_id).map_err(store_error)
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        self.get_with_image_references(chat_id).map_err(store_error)
    }

    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object> {
        aiden_chats::store::ChatStore::create(
            self,
            aiden_chats::store::NewChat {
                workspace_id: Some(workspace_id.to_owned()),
                provider_id: provider_id.map(str::to_owned),
                model: model.map(str::to_owned),
                ..Default::default()
            },
        )
        .map_err(store_error)
    }

    fn create_with(
        &self,
        workspace_id: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
        options: &ChatCreateOptions,
    ) -> HostResult<Object> {
        aiden_chats::store::ChatStore::create(
            self,
            aiden_chats::store::NewChat {
                workspace_id: Some(workspace_id.to_owned()),
                provider_id: provider_id.map(str::to_owned),
                model: model.map(str::to_owned),
                started_by: options.started_by.clone(),
                ..Default::default()
            },
        )
        .map_err(store_error)
    }

    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object> {
        self.append_message(
            chat_id,
            message,
            aiden_chats::store::AppendMeta {
                provider_id: Some(provider_id.to_owned()),
                model: Some(model.to_owned()),
                auto_title: true,
                reject_feature_owned: true,
                ..Default::default()
            },
        )
        .map_err(store_error)
    }

    fn append_with_thinking_level(
        &self,
        chat_id: &str,
        message: &Value,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
    ) -> HostResult<Object> {
        self.append_message(
            chat_id,
            message,
            aiden_chats::store::AppendMeta {
                provider_id: Some(provider_id.to_owned()),
                model: Some(model.to_owned()),
                auto_title: true,
                reject_feature_owned: true,
                thinking_level: Some(thinking_level.map(str::to_owned)),
                ..Default::default()
            },
        )
        .map_err(store_error)
    }

    fn rename(&self, chat_id: &str, title: &str, revision: &str) -> HostResult<Object> {
        const STALE: &str = "stale_revision";
        let fence = |chat: &Object| -> Result<(), aiden_chats::store::ChatStoreError> {
            if revision_matches(revision, chat) {
                Ok(())
            } else {
                Err(aiden_chats::store::ChatStoreError::Refused(STALE.to_owned()))
            }
        };
        aiden_chats::store::ChatStore::rename(self, chat_id, title, Some(&fence)).map_err(|error| {
            if matches!(&error, aiden_chats::store::ChatStoreError::Refused(message) if message == STALE) {
                stale_revision()
            } else {
                store_error(error)
            }
        })
    }

    fn remove(&self, chat_id: &str, revision: &str) -> HostResult<()> {
        const STALE: &str = "stale_revision";
        let guard = |chat: Option<&Object>| -> Result<(), aiden_chats::store::ChatStoreError> {
            match chat {
                Some(chat) if revision_matches(revision, chat) => Ok(()),
                Some(_) => Err(aiden_chats::store::ChatStoreError::Refused(STALE.to_owned())),
                None => Ok(()),
            }
        };
        aiden_chats::store::ChatStore::remove_if(self, chat_id, Some(&guard)).map_err(|error| {
            if matches!(&error, aiden_chats::store::ChatStoreError::Refused(message) if message == STALE) {
                stale_revision()
            } else {
                store_error(error)
            }
        })
    }

    fn read_image(&self, sha256: &str, size: u64) -> HostResult<Option<Vec<u8>>> {
        aiden_chats::store::ChatStore::read_image(self, sha256, size).map_err(store_error)
    }

    fn move_empty(&self, chat_id: &str, workspace_id: &str, revision: &str) -> HostResult<Object> {
        // The store's move has no revision fence of its own, so the revision is checked just
        // before it; the store still refuses a chat that has messages by then.
        let current = self
            .get_with_image_references(chat_id)
            .map_err(store_error)?
            .ok_or_else(|| HostError::service(ErrorCode::NotFound, "This Aiden chat no longer exists.", 404))?;
        assert_chat_revision(revision, &current)?;
        self.move_empty_chat_to_workspace(chat_id, workspace_id).map_err(store_error)
    }
}

fn stale_revision() -> HostError {
    ServiceError::new(ErrorCode::RevisionConflict, "The chat changed. Refresh it before trying again.", 409).into()
}

/// The store backend's revision fence: `revision` must still name `chat` (its summary or chat
/// revision), or the change is refused with `revision_conflict` (TS `assertCurrent`).
pub fn assert_chat_revision(revision: &str, chat: &Object) -> HostResult<()> {
    if revision_matches(revision, chat) { Ok(()) } else { Err(stale_revision()) }
}

/// A turn ready to run: the stream exists and the user message is saved.
pub struct TurnStart {
    /// The device that started it.
    pub device_id: String,
    /// Chat.
    pub chat_id: String,
    /// Stream.
    pub stream_id: String,
    /// Turn.
    pub turn_id: String,
    /// The user's text.
    pub text: String,
    /// The id the user message was already saved under.
    pub message_id: String,
    /// Resolved provider.
    pub provider_id: String,
    /// Resolved model.
    pub model_id: String,
    /// Requested thinking level.
    pub thinking_level: Option<String>,
    /// The stream's owner, through which the run publishes its events.
    pub owner: StreamOwner,
    /// The device's uploaded attachments this turn spent (images carry their bytes).
    pub attachments: Vec<Object>,
    /// A `skill` turn's prepared invocation: the lease hands its prompt to the generation in place
    /// of the user's text, while the saved message keeps only the text and the skill marker.
    pub skill: Option<aiden_skills::invocation::PreparedInvocation>,
    /// The device cannot show question prompts (`questionPromptsUnavailable`): the chat keeps
    /// `ask_user_question` declared and the turn refuses its call (`chatTurnToolRefusal`).
    pub question_prompts_unavailable: bool,
    /// The turn has no surface of its own to answer an approval card (`approvalsUnavailable`: an
    /// outside MCP app's turn), so memory stays recall-only.
    pub approvals_unavailable: bool,
    /// The Mac's Appearance inline-visuals preference the turn starts with (`inlineVisuals`), or
    /// `None` when the setting could not be read (the turn gets the default).
    pub inline_visuals: Option<String>,
    /// True when the turn was started under a lead chat's `chat:<lead>` audience (`leadChatTurn`).
    pub lead_chat_turn: bool,
    /// Tools excluded for this turn (e.g. `child_chats` for an outside MCP app).
    pub exclude_tool_names: BTreeSet<String>,
}

/// Why a runner refused a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnRefusal {
    /// The chat already runs a turn.
    Busy,
    /// Anything else, with a visible message.
    Failed(String),
}

/// Runs, stops and answers generations (the app's chat orchestration).
pub trait TurnRunner: Send + Sync {
    /// Whether `chat_id` has a live turn.
    fn is_busy(&self, chat_id: &str) -> bool;
    /// Starts the turn; resolves once it is admitted.
    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>>;
    /// Starts a Bot chat's turn under its Bot capability audience (`botAudienceId`). A runner that
    /// cannot admit that audience must not run the turn as an ordinary chat's.
    fn start_bot(&self, _start: TurnStart, _bot_audience_id: String) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async { Err(TurnRefusal::Failed("Bot turns are unavailable on this host.".to_owned())) })
    }
    /// Stops the run owned by `owner_document_id`.
    fn cancel(&self, stream_id: &str, owner_document_id: &str) -> bool;
    /// Answers a tool approval inside the run.
    fn approve(
        &self,
        approval_id: &str,
        decision: aiden_remote_proto::dto::ApprovalDecision,
        owner_document_id: &str,
        scope: Option<aiden_remote_proto::dto::ApprovalScope>,
    ) -> bool;
}

/// `AidenRemoteChatClassification`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Classification {
    /// The owning Bot.
    pub bot_id: Option<String>,
}

/// Services this chat surface runs on.
pub struct ChatServiceDeps {
    /// The chat store.
    pub store: Arc<dyn ChatBackend>,
    /// Streams (turns create one each).
    pub streams: StreamService,
    /// The model catalog (`resolve` reads it).
    pub models: Arc<dyn ModelsPort>,
    /// The runner.
    pub turns: Arc<dyn TurnRunner>,
    /// Wall clock (ms).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Randomness (summary snapshots, cursor key).
    pub random: Arc<dyn RandomSource>,
    /// `randomUUID()` for turn, stream and message ids.
    pub uuid: Arc<dyn Fn() -> String + Send + Sync>,
}

struct Snapshot {
    id: String,
    expires_at: i64,
    summaries: Vec<Value>,
    pages: Vec<(String, Page)>,
}

#[derive(Clone)]
struct Page {
    summaries: Vec<Value>,
    next_offset: Option<usize>,
}

/// `AidenRemoteChatService`.
pub struct ChatService {
    deps: ChatServiceDeps,
    cursor_secret: Vec<u8>,
    snapshots: Mutex<VecDeque<Snapshot>>,
    idempotency: IdempotencyLedger,
    /// Chats whose turn admission is between the busy check and the runner's start. TS reserves
    /// the chat with `beginSurfaceGeneration` before the user message is appended; this set is
    /// that reservation, so two concurrent turns cannot both save a message.
    claims: Arc<Mutex<HashSet<String>>>,
    summary: Option<SummarySources>,
    image_artifacts: Option<ImageArtifactProbe>,
    attachments: AttachmentStore,
    forks: Option<ForkDeps>,
    no_workspace: Option<NoWorkspace>,
    agent_slider: Option<AgentSlider>,
    skills: Option<ChatSkills>,
    /// `deviceSupportsQuestionPrompts`: whether a device negotiated `questions:respond`.
    question_prompts: Option<SkillGrantLookup>,
    /// `deviceIsOutsideApp`: whether a device is an outside MCP app (`type === "agent"`).
    /// Outside MCP app turns are never offered `child_chats`; a phone's are.
    device_is_outside_app: Option<AsyncFlagLookup>,
    /// `deviceSupportsContinueInNewChat`: whether a device negotiated `chat:continue-in-new-chat`.
    continue_in_new_chat: Option<SkillGrantLookup>,
    /// `inlineVisuals`: the Mac's Appearance setting a phone turn runs with (revision 28). An
    /// unreadable setting costs the phone nothing; the turn starts with the default.
    inline_visuals: Option<InlineVisualsLookup>,
    /// `chat_message_sent`'s origin/workspace lookups and its sink.
    analytics: ChatAnalytics,
    /// `options.contextPressure`: the host's own composer meter (`chat-context-pressure-v1`).
    context_pressure: Option<ContextPressureSource>,
    /// `options.newWorktrees` (`chat:new-worktree`, revision 53).
    new_worktrees: Option<NewWorktrees>,
    /// `options.workspaceFolderRefusal`: a turn in a chat whose folder is gone is refused before
    /// it is stored (revision 64).
    workspace_folder_refusal: Option<WorkspaceFolderRefusalPort>,
    /// `assigningNoWorkspace`: one phone create or move at a time while No workspace folders are
    /// in play, so two requests aimed at the same empty hidden folder cannot both see it free.
    no_workspace_assignments: Arc<Mutex<()>>,
    /// The retained Bot chats' authority, pause and turn preflight.
    bots: ChatBots,
    /// `options.spendingRefusal`.
    spending_refusal: Option<SpendingRefusal>,
    /// `options.visualViewer` (`chat-visual-viewer-v1`, revision 35).
    visual_viewer: Option<ChatVisualViewer>,
    /// `options.browserRecordings` (revision 46).
    browser_recordings: Option<ChatBrowserRecordings>,
}

/// `AidenRemoteRetainedBotChatAuthorizationRequest.access`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatAccess {
    /// Reads of the chat, its stream or its files.
    Read,
    /// Turns and every other change.
    Write,
}

/// `AidenRemoteRetainedBotChatAuthorizationRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedBotChatRequest {
    /// The paired device.
    pub device_id: String,
    /// The chat.
    pub chat_id: String,
    /// The chat's Bot.
    pub bot_id: String,
    /// Read or write.
    pub access: ChatAccess,
    /// `audience: "host-owner"`: only for reads by a paired desktop holding `host:events`, which
    /// sees Bot chats as the person at the host does.
    pub host_owner: bool,
}

/// `AidenRemoteRetainedBotChatAuthorizer`.
pub type RetainedBotChatAuthorizer =
    Arc<dyn Fn(RetainedBotChatRequest) -> BoxFut<'static, HostResult<bool>> + Send + Sync>;

/// `AidenRemoteBotTurnAuthorityPreflightRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotTurnAuthorityRequest {
    /// The Bot capability audience the turn is admitted under.
    pub audience_id: String,
    /// The Bot.
    pub bot_id: String,
    /// Its chat.
    pub chat_id: String,
    /// The resolved provider.
    pub provider_id: String,
    /// The resolved model.
    pub model: String,
}

/// `AidenRemoteBotTurnAuthorityPreflight`; resolves to `supportsCompanionImages`.
pub type BotTurnAuthorityPreflight =
    Arc<dyn Fn(BotTurnAuthorityRequest) -> BoxFut<'static, HostResult<bool>> + Send + Sync>;

/// `options.botMutations`: held for as long as the returned guard lives. The host wires the gate
/// its Bot edits, deletes and pauses use.
pub trait BotMutationLane: Send + Sync {
    /// Waits for every earlier change of `bot_id`.
    fn enter(&self, bot_id: &str) -> BoxFut<'static, Box<dyn Send>>;
}

/// A Bot chat's place in its Bot's mutation lane; empty for an ordinary chat.
#[must_use = "the change must run while the guard lives"]
pub struct ChatMutationGuard {
    _lane: Option<Box<dyn Send>>,
}

/// One waiting line per Bot, for a host that does not share its own gate.
#[derive(Default)]
struct OwnBotMutationLane(Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>);

impl BotMutationLane for OwnBotMutationLane {
    fn enter(&self, bot_id: &str) -> BoxFut<'static, Box<dyn Send>> {
        let lane = Arc::clone(lock(&self.0).entry(bot_id.to_owned()).or_default());
        Box::pin(async move { Box::new(lane.lock_owned().await) as Box<dyn Send> })
    }
}

/// The retained Bot chats' options on [`ChatService`] (`aiden-remote-chats.ts`). Without
/// `retained_authorizer`, every read and write of a Bot chat is denied; without `turn_preflight`,
/// every Bot turn is.
#[derive(Clone)]
#[allow(clippy::type_complexity, reason = "one closure per TS option")]
pub struct ChatBots {
    /// `bots.get(botId)`: whether the Bot exists. Absent: the chat's own `botId` is trusted.
    pub exists: Option<Arc<dyn Fn(&str) -> HostResult<bool> + Send + Sync>>,
    /// `botMutations`.
    pub mutations: Arc<dyn BotMutationLane>,
    /// `retainedBotChatAuthorizer`.
    pub retained_authorizer: Option<RetainedBotChatAuthorizer>,
    /// `durableBotSessions`: true while this host serves Bots' durable sessions, so a turn sent
    /// to a Bot's old workspace chat row is refused.
    pub durable_sessions: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// `botTurnAuthorityPreflight`.
    pub turn_preflight: Option<BotTurnAuthorityPreflight>,
    /// `botAudience`: absent, each device is its own audience.
    pub audience: Option<Arc<dyn Fn(&str) -> String + Send + Sync>>,
    /// `botPaused`; an unreadable pause record refuses the turn too.
    pub paused: Option<Arc<dyn Fn(String) -> BoxFut<'static, HostResult<bool>> + Send + Sync>>,
    /// `botOfChat`: the Bot whose own conversation a lead chat is.
    pub bot_of_chat: Option<Arc<dyn Fn(String) -> BoxFut<'static, HostResult<Option<String>>> + Send + Sync>>,
}

impl Default for ChatBots {
    fn default() -> Self {
        Self {
            exists: None,
            mutations: Arc::new(OwnBotMutationLane::default()),
            retained_authorizer: None,
            durable_sessions: None,
            turn_preflight: None,
            audience: None,
            paused: None,
            bot_of_chat: None,
        }
    }
}

/// `spendingRefusal({ id, botId })`: the refusal text while the chat or its Bot is over its limit.
pub type SpendingRefusal =
    Arc<dyn Fn(String, Option<String>) -> BoxFut<'static, HostResult<Option<String>>> + Send + Sync>;

/// `options.visualViewer`.
#[derive(Clone)]
#[allow(clippy::type_complexity, reason = "one closure per TS option")]
pub struct ChatVisualViewer {
    /// `htmlFor(chatId, mediaId)`: the artifact's saved markup.
    pub html_for: Arc<dyn Fn(String, String) -> BoxFut<'static, HostResult<Option<String>>> + Send + Sync>,
    /// `render(source, appearance)`.
    pub render: crate::workspace_artifacts::WorkspaceArtifactRenderFn,
}

/// `options.browserRecordings`.
#[derive(Clone)]
#[allow(clippy::type_complexity, reason = "one closure per TS option")]
pub struct ChatBrowserRecordings {
    /// `read(recordingId)`: its MIME type and bytes, or `None` once it is gone.
    pub read: Arc<dyn Fn(String) -> BoxFut<'static, HostResult<Option<(String, Vec<u8>)>>> + Send + Sync>,
    /// `namedByLiveRun(chatId, recordingId)`: a run of this chat that is still going showed it.
    pub named_by_live_run: Option<Arc<dyn Fn(&str, &str) -> bool + Send + Sync>>,
}

/// `AIDEN_REMOTE_LEGACY_BOT_TURN_MESSAGE`: what an older Mac sees when it sends to a Bot through
/// the workspace chat routes.
pub const LEGACY_BOT_TURN_MESSAGE: &str =
    "Update Aiden on this device to chat with this Bot. Bots now keep one conversation on the computer that runs them.";

fn endpoint_unavailable() -> HostError {
    HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404)
}

/// The Agent Slider (contract revision 70): `deviceSupportsAgentSlider` and `hostHasAgentSlider`.
#[derive(Clone)]
pub struct AgentSlider {
    /// Whether the device holds the slider: it echoes the chat's saved level, fitted here.
    pub device_supports: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Whether the host keeps a readable slider (absent: never, so no level is saved).
    pub host_has: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

/// `contextPressure(chatId, selection)`: the host's own meter, or `None` when it cannot project.
pub type ContextPressureProject =
    Arc<dyn Fn(&str, Option<(String, String)>) -> BoxFut<'static, Option<Object>> + Send + Sync>;

/// `inlineVisuals()`: the host's Appearance inline-visuals preference (`off`, `automatic` or
/// `on_request`), or `None` when the setting cannot be read.
pub type InlineVisualsLookup = Arc<dyn Fn() -> BoxFut<'static, Option<String>> + Send + Sync>;

/// A per-device or per-workspace lookups the analytics decision needs.
pub type AsyncFlagLookup = Arc<dyn Fn(&str) -> BoxFut<'static, bool> + Send + Sync>;

/// A lookup's answer; an unwired lookup answers no.
async fn flag(lookup: Option<&AsyncFlagLookup>, id: &str) -> bool {
    match lookup {
        Some(lookup) => lookup(id).await,
        None => false,
    }
}

/// Where a person's message came from, as `chat_message_sent` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageOrigin {
    /// A Bot chat's message.
    Bot,
    /// A paired Mac or Linux desktop.
    Peer,
    /// A phone or tablet.
    Phone,
}

impl MessageOrigin {
    /// The registry event's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bot => "bot",
            Self::Peer => "peer",
            Self::Phone => "phone",
        }
    }
}

/// One `chat_message_sent` event's facts: the service decides them, the host reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessageFacts {
    /// The provider the turn ran on.
    pub provider_id: String,
    /// The model the turn ran on.
    pub model: String,
    /// The turn's thinking level.
    pub thinking_level: Option<String>,
    /// Where the message came from.
    pub origin: MessageOrigin,
    /// Whether the chat is in a real workspace folder.
    pub in_workspace: bool,
}

/// `reportChatMessageSent`: the host's analytics registry event.
pub type MessageSentSink = Arc<dyn Fn(SentMessageFacts) + Send + Sync>;

/// The product-analytics lookups a phone's message is counted through.
#[derive(Clone, Default)]
pub struct ChatAnalytics {
    /// `deviceReportsAnalytics(deviceId)`: absent counts as reporting.
    pub device_reports: Option<AsyncFlagLookup>,
    /// `deviceIsPeer(deviceId)`: a paired desktop instead of a phone.
    pub device_is_peer: Option<AsyncFlagLookup>,
    /// `isFolderWorkspace(workspaceId)`: a real workspace folder (Bot chats never are one).
    pub is_folder_workspace: Option<AsyncFlagLookup>,
    /// Where the event goes.
    pub sink: Option<MessageSentSink>,
    /// `reportSkillUsed`: the `skill_used` event a skill turn reports once its message is saved.
    pub skill: Option<Arc<dyn aiden_skills::invocation::SkillAnalytics>>,
}

/// `options.contextPressure`: the next-request context pressure the host's own composer meter
/// shows, priced for `selection` when the device picks a model it has not sent with yet.
#[derive(Clone)]
pub struct ContextPressureSource {
    /// `contextPressure(chatId, selection)`; `None` when the host cannot project the chat now.
    pub project: ContextPressureProject,
}

/// `create(deviceId, sourceWorkspaceId, text, chatId)`.
pub type NewWorktreeCreate =
    Arc<dyn Fn(&str, &str, &str, &str) -> BoxFut<'static, HostResult<NewWorktree>> + Send + Sync>;
/// `discard(workspaceId)`.
pub type NewWorktreeDiscard = Arc<dyn Fn(&str) -> BoxFut<'static, HostResult<()>> + Send + Sync>;
/// `worktreeBranch(chatId, workspaceId)`.
pub type NewWorktreeBranch = Arc<dyn Fn(&str, &str) -> BoxFut<'static, Option<String>> + Send + Sync>;
/// `workspaceFolderMissing(workspaceId)`.
pub type WorkspaceFolderMissing = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// `{ workspaceId, branch }`: the managed worktree a chat's first message runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWorktree {
    /// The worktree's workspace.
    pub workspace_id: String,
    /// Its branch, for example `aiden/fix-the-login-bug`.
    pub branch: String,
}

/// `WorkspaceFolderRemoteRefusal`: the path-free sentence a turn refused for a missing folder
/// answers with, and which folder was gone (revision 64).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFolderRefusal {
    /// The path-free sentence.
    pub message: String,
    /// `folder_missing` or `worktree_missing`.
    pub reason: String,
}

/// `WORKSPACE_FOLDER_MISSING_REMOTE_REFUSAL`: the path-free sentence a phone hears when a chat's
/// workspace folder is gone.
pub const WORKSPACE_FOLDER_MISSING_REMOTE_REFUSAL: &str = "This chat's workspace folder is missing on your computer. It may have been moved, renamed or deleted, or its drive isn't connected. Put it back, then send again.";

/// `MANAGED_WORKTREE_MISSING_REMOTE_REFUSAL`.
pub const MANAGED_WORKTREE_MISSING_REMOTE_REFUSAL: &str = "This chat's worktree folder is missing on your computer. Put it back, or restore it from the chat on your computer, then send again.";

/// `SERVER_WORKSPACE_FOLDER_MISSING_REMOTE_REFUSAL`.
pub const SERVER_WORKSPACE_FOLDER_MISSING_REMOTE_REFUSAL: &str = "This chat's workspace folder is missing on the server. It may have been moved, renamed or deleted, or its drive isn't connected. Put it back, then send again.";

/// `checkedWorkspaceFolder`: the folder whose absence counts — an Aiden-managed worktree's
/// checkout root, else the workspace folder.
pub fn checked_workspace_folder(record: &Value) -> Option<&str> {
    record
        .get("managedWorktree")
        .and_then(Value::as_object)
        .and_then(|managed| managed.get("worktreePath"))
        .and_then(Value::as_str)
        .or_else(|| record.get("folderPath").and_then(Value::as_str))
        .filter(|folder| !folder.is_empty())
}

/// `workspaceFolderCheckApplies`: a No Access workspace never touches its folder, and a No
/// workspace chat's hidden folder is made again when the chat next runs.
pub fn workspace_folder_check_applies(record: &Value) -> bool {
    let folder = record.get("folderPath").and_then(Value::as_str).is_some_and(|folder| !folder.is_empty());
    let no_workspace = record.get("noWorkspace").and_then(Value::as_bool) == Some(true);
    let permission_none = record.get("permission").and_then(Value::as_str) == Some("none");
    folder && !no_workspace && !permission_none
}

/// `workspaceFolderMissing`: this workspace's folder (or its managed worktree's checkout root)
/// is checked and gone. A permission or I/O error is not proof it is gone.
pub fn workspace_folder_missing(record: &Value) -> bool {
    if !workspace_folder_check_applies(record) {
        return false;
    }
    let Some(folder) = checked_workspace_folder(record) else {
        return false;
    };
    match std::fs::metadata(folder) {
        Ok(metadata) => !metadata.is_dir(),
        Err(error) => matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory),
    }
}

/// Which host a paired device is talking to: the desktop app on a Mac, or `aiden serve`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceFolderRefusalHost {
    /// The desktop app on a Mac.
    Mac,
    /// `aiden serve`, which may run on Linux and has no chat window to restore a worktree from.
    Server,
}

/// `workspaceFolderRemoteRefusal`: the path-free sentence and reason a paired device hears for a
/// missing folder, or `None` when the folder is present (or the check does not apply).
pub fn workspace_folder_remote_refusal(
    record: &Value,
    host: WorkspaceFolderRefusalHost,
) -> Option<WorkspaceFolderRefusal> {
    if !workspace_folder_missing(record) {
        return None;
    }
    let worktree = record.get("managedWorktree").and_then(Value::as_object).is_some();
    let message = match (host, worktree) {
        (WorkspaceFolderRefusalHost::Server, true) => SERVER_MANAGED_WORKTREE_MISSING_REMOTE_REFUSAL,
        (WorkspaceFolderRefusalHost::Server, false) => SERVER_WORKSPACE_FOLDER_MISSING_REMOTE_REFUSAL,
        (WorkspaceFolderRefusalHost::Mac, true) => MANAGED_WORKTREE_MISSING_REMOTE_REFUSAL,
        (WorkspaceFolderRefusalHost::Mac, false) => WORKSPACE_FOLDER_MISSING_REMOTE_REFUSAL,
    };
    Some(WorkspaceFolderRefusal {
        message: message.to_owned(),
        reason: if worktree { "worktree_missing" } else { "folder_missing" }.to_owned(),
    })
}

/// `SERVER_MANAGED_WORKTREE_MISSING_REMOTE_REFUSAL`.
pub const SERVER_MANAGED_WORKTREE_MISSING_REMOTE_REFUSAL: &str =
    "This chat's worktree folder is missing on the server. Put it back, then send again.";

/// `options.workspaceFolderRefusal(workspaceId)`: `Some` when the folder is gone.
pub type WorkspaceFolderRefusalPort =
    Arc<dyn Fn(&str) -> BoxFut<'static, Option<WorkspaceFolderRefusal>> + Send + Sync>;

/// `options.newWorktrees` (`chat:new-worktree`, revision 53): the host makes a managed worktree
/// from a chat's workspace, keyed by the chat, so a retry never makes a second one.
#[derive(Clone)]
pub struct NewWorktrees {
    /// `create(deviceId, sourceWorkspaceId, text, chatId)`.
    pub create: NewWorktreeCreate,
    /// `discard(workspaceId)`: a worktree the chat never moved into is taken away again.
    pub discard: Option<NewWorktreeDiscard>,
    /// `worktreeBranch(chatId, workspaceId)`: the worktree this chat already made for it, if any.
    pub worktree_branch: NewWorktreeBranch,
}

/// `fittedThinkingLevel(providerId, levels, requested)`: the level `requested` runs with on a
/// model offering `levels`, as the model defaults are fitted. `None` when it offers none.
pub fn fitted_thinking_level(provider_id: &str, levels: &[String], requested: Option<&str>) -> Option<String> {
    use aiden_provider_prefs::thinking::{ANTHROPIC, CODEX, GOOGLE, ThinkingFamily, normalize_provider_thinking_level};
    if levels.is_empty() {
        return None;
    }
    let family = |family: &ThinkingFamily| {
        let offered: Vec<&'static str> =
            family.levels.iter().copied().filter(|level| levels.iter().any(|l| l == level)).collect();
        family.normalize(&offered, requested).to_owned()
    };
    Some(match provider_id {
        "google" => family(&GOOGLE),
        "openai-codex" => family(&CODEX),
        "anthropic" => family(&ANTHROPIC),
        _ => {
            let offered: Vec<&str> = levels.iter().map(String::as_str).collect();
            normalize_provider_thinking_level(&offered, requested).to_owned()
        }
    })
}

/// `options.noWorkspace`: No workspace chats keep a hidden folder each. `target` gives the
/// workspace a new chat that asked for `noWorkspace` goes to, and `release` lets go of a hidden
/// folder a moved chat left empty. Absent: workspaces are used as requested.
#[derive(Clone)]
pub struct NoWorkspace {
    /// The workspace a `noWorkspace` create lands in.
    pub target: NoWorkspaceTarget,
    /// Lets go of a hidden folder a chat left (best effort).
    pub release: NoWorkspaceRelease,
}

/// `noWorkspace.target(workspaceId)`.
pub type NoWorkspaceTarget = Arc<dyn Fn(&str) -> HostResult<String> + Send + Sync>;

/// `noWorkspace.release(workspaceId)`.
pub type NoWorkspaceRelease = Arc<dyn Fn(&str) -> HostResult<()> + Send + Sync>;

/// `imageArtifactRecoveryPending`/`Unavailable` for one chat.
pub type ImageArtifactProbe = Arc<dyn Fn(&str) -> ImageArtifactState + Send + Sync>;

/// The live run's times for one chat (revision 51).
pub type RunTimesProbe = Arc<dyn Fn(&str) -> Option<RunTimes> + Send + Sync>;

/// Whether a chat's title is still being generated.
pub type TitlePendingProbe = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// A set of chat ids, as the summary rows' live state reports them.
pub type ChatIdSet = Arc<dyn Fn() -> HashSet<String> + Send + Sync>;

/// Whether a chat's image artifacts are still recovering or need storage repair.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImageArtifactState {
    /// An interrupted image response is still being recovered.
    pub pending: bool,
    /// Storage repair is needed before the chat can be read.
    pub unavailable: bool,
}

/// Read markers as summary rows read them (a snapshot failure hides unread dots, never the list).
pub trait SummaryMarkers: Send + Sync {
    /// `snapshot()`.
    fn snapshot(&self) -> Result<aiden_shared::chat_row_state::ChatReadMarkersSnapshot, String>;
    /// `markRead(chatId, throughAt, sequence?)`.
    fn mark_read(&self, chat_id: &str, through_at: f64, sequence: Option<f64>) -> Result<bool, String>;
    /// `remove(chatId)`: the shared deletion drops a deleted chat's marker.
    fn remove(&self, _chat_id: &str) -> Result<(), String> {
        Ok(())
    }
}

impl SummaryMarkers for aiden_chats::read_markers::ChatReadMarkerStore {
    fn snapshot(&self) -> Result<aiden_shared::chat_row_state::ChatReadMarkersSnapshot, String> {
        aiden_chats::read_markers::ChatReadMarkerStore::snapshot(self).map_err(|error| error.to_string())
    }

    fn mark_read(&self, chat_id: &str, through_at: f64, sequence: Option<f64>) -> Result<bool, String> {
        aiden_chats::read_markers::ChatReadMarkerStore::mark_read(self, chat_id, through_at, sequence)
            .map_err(|error| error.to_string())
    }

    fn remove(&self, chat_id: &str) -> Result<(), String> {
        aiden_chats::read_markers::ChatReadMarkerStore::remove(self, chat_id).map_err(|error| error.to_string())
    }
}

/// Inbox triage as summary rows read it (a snapshot failure leaves its fields out).
pub trait SummaryTriage: Send + Sync {
    /// `snapshot()`.
    fn snapshot(&self) -> Result<aiden_chats::triage::TriageSnapshot, String>;
    /// `set(chatId, patch, { ifRevision })` (`POST /chats/{id}/triage`). A read-only source
    /// refuses the write.
    fn set(
        &self,
        _chat_id: &str,
        _patch: &aiden_chats::triage::TriagePatch,
        _if_revision: Option<f64>,
    ) -> Result<aiden_chats::triage::TriageResult, String> {
        Err("Inbox triage is read-only here.".to_owned())
    }
    /// `remove(chatId)`: the shared deletion drops a deleted chat's triage.
    fn remove(&self, _chat_id: &str) -> Result<(), String> {
        Ok(())
    }
    /// `wake(chatId)`: a turn brings a snoozed chat back (Pin and Done stay).
    fn wake(&self, _chat_id: &str) -> Result<bool, String> {
        Ok(false)
    }
}

impl SummaryTriage for aiden_chats::triage::ChatTriageStore {
    fn snapshot(&self) -> Result<aiden_chats::triage::TriageSnapshot, String> {
        aiden_chats::triage::ChatTriageStore::snapshot(self).map_err(|error| error.to_string())
    }

    fn set(
        &self,
        chat_id: &str,
        patch: &aiden_chats::triage::TriagePatch,
        if_revision: Option<f64>,
    ) -> Result<aiden_chats::triage::TriageResult, String> {
        aiden_chats::triage::ChatTriageStore::set(self, chat_id, patch, if_revision).map_err(|error| error.to_string())
    }

    fn remove(&self, chat_id: &str) -> Result<(), String> {
        aiden_chats::triage::ChatTriageStore::remove(self, chat_id).map_err(|error| error.to_string())
    }

    fn wake(&self, chat_id: &str) -> Result<bool, String> {
        aiden_chats::triage::ChatTriageStore::wake(self, chat_id).map_err(|error| error.to_string())
    }
}

/// `projectAidenRemoteChatTriage(chatId, entry)`: the chat's triage after a write, in RFC 3339.
pub fn project_chat_triage(chat_id: &str, entry: Option<&aiden_chats::triage::TriageEntry>) -> Value {
    let iso = |at: f64| aiden_remote_host::chats::iso_time(at).unwrap_or_default();
    let mut out = Object::new();
    out.insert("chatId", chat_id.into());
    out.insert("revision", Value::from(entry.map_or(0.0, |e| e.revision)));
    out.insert("updatedAt", iso(entry.map_or(0.0, |e| e.updated_at)).into());
    if let Some(at) = entry.and_then(|e| e.pinned_at) {
        out.insert("pinnedAt", iso(at).into());
    }
    if let Some(at) = entry.and_then(|e| e.done_at) {
        out.insert("doneAt", iso(at).into());
    }
    if let Some(at) = entry.and_then(|e| e.snoozed_until) {
        out.insert("snoozedUntil", iso(at).into());
    }
    Value::Object(out)
}

/// TS `RFC3339_TIME` plus `Date.parse`: a bounded (40) RFC 3339 time with at most nine
/// fraction digits, as epoch milliseconds.
fn triage_time(value: &str) -> Option<f64> {
    if value.len() > 40 {
        return None;
    }
    let parts = aiden_remote_proto::time::parse_rfc3339_parts(value, "time").ok()?;
    if parts.fraction_digits.len() > 9 {
        return None;
    }
    Some(parts.milliseconds as f64)
}

/// `parseAidenRemoteChatTriage`: `{pinned?, done?, snoozeUntil?, restoreDoneAt?, ifRevision?}`.
pub fn parse_chat_triage(input: &Value) -> HostResult<(aiden_chats::triage::TriagePatch, Option<f64>)> {
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The chat triage request is invalid.", 400);
    let record = input.as_object().ok_or_else(invalid)?;
    const KEYS: [&str; 5] = ["pinned", "done", "snoozeUntil", "restoreDoneAt", "ifRevision"];
    if record.keys().any(|key| !KEYS.contains(&key.as_str())) {
        return Err(invalid());
    }
    let mut patch = aiden_chats::triage::TriagePatch::default();
    if let Some(value) = record.get("pinned") {
        patch.pinned = Some(value.as_bool().ok_or_else(invalid)?);
    }
    if let Some(value) = record.get("done") {
        patch.done = Some(value.as_bool().ok_or_else(invalid)?);
    }
    if let Some(value) = record.get("restoreDoneAt") {
        if patch.done != Some(true) || record.get("ifRevision").is_none() {
            return Err(invalid());
        }
        let at = value.as_str().and_then(triage_time).ok_or_else(invalid)?;
        if at < 0.0 {
            return Err(invalid());
        }
        patch.restore_done_at = Some(at);
    }
    if let Some(value) = record.get("snoozeUntil") {
        if value.is_null() {
            patch.snooze_until = Some(None);
        } else {
            let at = value.as_str().and_then(triage_time).ok_or_else(invalid)?;
            if at <= 0.0 {
                return Err(invalid());
            }
            patch.snooze_until = Some(Some(at));
        }
    }
    if patch.pinned.is_none() && patch.done.is_none() && patch.snooze_until.is_none() && patch.restore_done_at.is_none()
    {
        return Err(invalid());
    }
    let Some(if_revision) = record.get("ifRevision") else {
        return Ok((patch, None));
    };
    let revision = if_revision.as_f64().ok_or_else(invalid)?;
    if !revision.is_finite() || revision.fract() != 0.0 || revision < 0.0 || revision > 9_007_199_254_740_991.0 {
        return Err(invalid());
    }
    Ok((patch, Some(revision)))
}

/// The parsed triage request as the idempotency ledger fingerprints it.
fn triage_fingerprint(patch: &aiden_chats::triage::TriagePatch, if_revision: Option<f64>) -> Value {
    let mut fields = Object::new();
    if let Some(pinned) = patch.pinned {
        fields.insert("pinned", pinned.into());
    }
    if let Some(done) = patch.done {
        fields.insert("done", done.into());
    }
    if let Some(at) = patch.restore_done_at {
        fields.insert("restoreDoneAt", Value::from(at));
    }
    if let Some(until) = patch.snooze_until {
        fields.insert("snoozeUntil", until.map_or(Value::Null, Value::from));
    }
    let mut out = Object::new();
    out.insert("patch", Value::Object(fields));
    if let Some(revision) = if_revision {
        out.insert("ifRevision", Value::from(revision));
    }
    Value::Object(out)
}

/// Where summary rows' live state, read markers and Inbox triage come from. The app wires the
/// shared stores once; an unwired service keeps the index-only summary (empty approvals, no
/// read markers, no triage).
#[derive(Clone)]
pub struct SummarySources {
    /// `isTitlePending(chatId)`.
    pub title_pending: TitlePendingProbe,
    /// Chats with a live run.
    pub active: ChatIdSet,
    /// Chats with a pending approval.
    pub approvals: ChatIdSet,
    /// Chats with a pending question.
    pub inputs: ChatIdSet,
    /// The live run's times (revision 51).
    pub run_times: RunTimesProbe,
    /// The shared read markers (`chat-read-markers.json`).
    pub markers: Option<Arc<dyn SummaryMarkers>>,
    /// The shared Inbox triage (`chat-triage.json`).
    pub triage: Option<Arc<dyn SummaryTriage>>,
}

/// Releases a chat's turn-admission claim when admission ends, however it ends.
struct TurnClaim {
    claims: Arc<Mutex<HashSet<String>>>,
    chat_id: String,
}

impl TurnClaim {
    fn try_new(claims: &Arc<Mutex<HashSet<String>>>, chat_id: &str) -> Option<Self> {
        let inserted = claims.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(chat_id.to_owned());
        inserted.then(|| Self { claims: Arc::clone(claims), chat_id: chat_id.to_owned() })
    }
}

impl Drop for TurnClaim {
    fn drop(&mut self) {
        self.claims.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&self.chat_id);
    }
}

fn not_found_chat() -> HostError {
    HostError::service(ErrorCode::NotFound, "This Aiden chat no longer exists.", 404)
}

/// `parseAidenRemoteChatNewWorktreeRequest`: exactly `{ text }`, non-blank and bounded.
fn parse_new_worktree(input: &Value) -> HostResult<String> {
    aiden_remote_proto::fork::parse_new_worktree_request(input)
        .map_err(|_| HostError::service(ErrorCode::InvalidRequest, "The new worktree request is invalid.", 400))
}

/// The `operation_stale` a chat with messages answers with.
fn chat_has_messages() -> HostError {
    HostError::service(ErrorCode::OperationStale, "This chat already has messages, so it stays in its workspace.", 409)
}

/// `{ chat, branch }`: the chat, now in the worktree's workspace, and that worktree's branch.
fn new_worktree_result(service: &ChatService, chat: &Object, branch: String) -> HostResult<Value> {
    let id = chat.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    let projected = project_chat_with(chat, service.title_pending(&id))?;
    let mut out = Object::new();
    out.insert("chat", projected);
    out.insert("branch", branch.as_str().into());
    Ok(Value::Object(out))
}

fn safe_id(value: &str, label: &str) -> HostResult<String> {
    if is_safe_id(value) {
        Ok(value.to_owned())
    } else {
        Err(HostError::service(ErrorCode::InvalidRequest, format!("The {label} identifier is invalid."), 400))
    }
}

fn cursor_invalid() -> HostError {
    HostError::service(ErrorCode::InvalidRequest, "The chat summary cursor is invalid.", 400)
}

fn cursor_expired() -> HostError {
    HostError::service(ErrorCode::InvalidRequest, "The chat summary cursor is invalid or expired.", 400)
}

/// A stored image the phone may display (`AidenRemoteAttachmentContent`).
#[derive(Debug)]
pub struct AttachmentContent {
    /// The bytes.
    pub bytes: Vec<u8>,
    /// `image/png` or `image/jpeg`.
    pub mime_type: String,
    /// The stored content hash, when the attachment carries one.
    pub sha256: Option<String>,
}

/// `parseTitle`: exactly `{ title }`, 1–200 characters before trimming, non-empty after.
fn parse_title(input: &Value) -> HostResult<String> {
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The chat title is invalid.", 400);
    let record = input.as_object().ok_or_else(invalid)?;
    if record.keys().any(|key| key != "title") || record.len() != 1 {
        return Err(invalid());
    }
    let title = record.get("title").and_then(Value::as_str).ok_or_else(invalid)?;
    if title.is_empty() || title.chars().count() > 200 {
        return Err(invalid());
    }
    let title = title.trim();
    if title.is_empty() {
        return Err(invalid());
    }
    Ok(title.to_owned())
}

/// `imageBytesMatchMime`.
fn image_bytes_match_mime(bytes: &[u8], mime_type: &str) -> bool {
    match mime_type {
        "image/png" => bytes.len() >= 8 && bytes[..8] == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a],
        "image/jpeg" => bytes.len() >= 3 && bytes[..3] == [0xff, 0xd8, 0xff],
        _ => false,
    }
}

/// `remoteImageHasCompleteTrailer`: a truncated raster is never served.
fn remote_image_has_complete_trailer(bytes: &[u8], mime_type: &str) -> bool {
    if mime_type == "image/jpeg" {
        return bytes.len() >= 2 && bytes[bytes.len() - 2] == 0xff && bytes[bytes.len() - 1] == 0xd9;
    }
    const IEND: [u8; 12] = [0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130];
    bytes.len() >= IEND.len()
        && IEND.iter().enumerate().all(|(index, value)| bytes[bytes.len() - IEND.len() + index] == *value)
}

fn ledger_error(error: LedgerError) -> HostError {
    match error {
        LedgerError::Action(error) => error,
        LedgerError::Contract(code) | LedgerError::Replayed(code) => ServiceError::new(
            code.error_code(),
            "This chat request cannot be safely repeated.",
            if code == aiden_remote_host::operations::ContractCode::IdempotencyCapacity { 429 } else { 409 },
        )
        .into(),
    }
}

impl ChatService {
    /// A service over `deps`. The summary cursor key is random per process, as in TS.
    pub fn new(deps: ChatServiceDeps) -> HostResult<Self> {
        let cursor_secret = deps.random.bytes(32).map_err(|_| HostError::msg("Aiden could not read randomness."))?;
        let now = Arc::clone(&deps.now);
        let uuid = Arc::clone(&deps.uuid);
        let idempotency =
            IdempotencyLedger::new(None, LedgerOptions::new(now, Arc::new(move || format!("op_chat_{}", uuid()))))
                .map_err(|_| HostError::msg("Aiden could not prepare the chat ledger."))?;
        Ok(Self {
            deps,
            cursor_secret,
            snapshots: Mutex::new(VecDeque::new()),
            idempotency,
            claims: Arc::default(),
            summary: None,
            image_artifacts: None,
            attachments: AttachmentStore::default(),
            forks: None,
            no_workspace: None,
            agent_slider: None,
            skills: None,
            question_prompts: None,
            device_is_outside_app: None,
            continue_in_new_chat: None,
            inline_visuals: None,
            analytics: ChatAnalytics::default(),
            context_pressure: None,
            new_worktrees: None,
            workspace_folder_refusal: None,
            no_workspace_assignments: Arc::default(),
            bots: ChatBots::default(),
            spending_refusal: None,
            visual_viewer: None,
            browser_recordings: None,
        })
    }

    /// Wires the retained Bot chats' authority, pause and turn preflight.
    #[must_use]
    pub fn with_bots(mut self, bots: ChatBots) -> Self {
        self.bots = bots;
        self
    }

    /// Wires `spendingRefusal`.
    #[must_use]
    pub fn with_spending_refusal(mut self, refusal: SpendingRefusal) -> Self {
        self.spending_refusal = Some(refusal);
        self
    }

    /// Wires the phone's visual viewer (`chat-visual-viewer-v1`).
    #[must_use]
    pub fn with_visual_viewer(mut self, viewer: ChatVisualViewer) -> Self {
        self.visual_viewer = Some(viewer);
        self
    }

    /// Wires the in-app browser's recordings (revision 46).
    #[must_use]
    pub fn with_browser_recordings(mut self, recordings: ChatBrowserRecordings) -> Self {
        self.browser_recordings = Some(recordings);
        self
    }

    /// `supportsVisualViewer`.
    pub fn supports_visual_viewer(&self) -> bool {
        self.visual_viewer.is_some()
    }

    /// `supportsBrowserRecordings`.
    pub fn supports_browser_recordings(&self) -> bool {
        self.browser_recordings.is_some()
    }

    /// `botAudienceFor(deviceId)`.
    fn bot_audience_for(&self, device_id: &str) -> String {
        self.bots.audience.as_ref().map_or_else(|| device_id.to_owned(), |audience| audience(device_id))
    }

    /// `authorizeRetainedBotChat(request)`: a missing, failing or refusing authority is a denial.
    pub async fn authorize_retained_bot_chat(&self, request: RetainedBotChatRequest) -> bool {
        let Some(authorizer) = &self.bots.retained_authorizer else { return false };
        matches!(authorizer(request).await, Ok(true))
    }

    /// `runMutation(deviceId, chatId, expected, action)` up to the action: a Bot chat's change
    /// waits its turn with the Bot's own edits, then the chat's owner and the Bot policy are
    /// checked again right before the effect, which runs while the returned guard lives.
    pub async fn begin_mutation(
        &self,
        device_id: &str,
        chat_id: &str,
        expected: &Classification,
    ) -> HostResult<ChatMutationGuard> {
        let lane = match &expected.bot_id {
            Some(bot_id) => Some(self.bots.mutations.enter(bot_id).await),
            None => None,
        };
        let current = self.classify(chat_id)?;
        if current.bot_id != expected.bot_id {
            return Err(not_found_chat());
        }
        if let Some(bot_id) = current.bot_id {
            let request = RetainedBotChatRequest {
                device_id: device_id.to_owned(),
                chat_id: chat_id.to_owned(),
                bot_id,
                access: ChatAccess::Write,
                host_owner: false,
            };
            if !self.authorize_retained_bot_chat(request).await {
                return Err(not_found_chat());
            }
        }
        Ok(ChatMutationGuard { _lane: lane })
    }

    /// `refuseIfBotPaused(chat)`: nothing ran, so the same key runs once the Bot is resumed.
    async fn refuse_if_bot_paused(&self, bot_id: Option<&str>) -> Result<(), ActionError> {
        let (Some(bot_id), Some(paused)) = (bot_id, &self.bots.paused) else { return Ok(()) };
        if !paused(bot_id.to_owned()).await.map_err(ActionError::Failed)? {
            return Ok(());
        }
        Err(ActionError::NotExecuted(HostError::service(
            ErrorCode::OperationStale,
            "This Bot is paused. Resume it to continue.",
            409,
        )))
    }

    /// `visualDocument(chatId, visualId, appearance)`: the phone viewer document for one visual a
    /// message projects, with the same images the desktop draws it with.
    pub async fn visual_document(
        &self,
        chat_id: &str,
        visual_id: &str,
        appearance: crate::workspace_artifacts::VisualViewerAppearance,
    ) -> HostResult<String> {
        use crate::workspace_artifacts::VisualViewerSource;
        use aiden_remote_host::chats::{MessageVisual, message_visual, message_visual_images};
        let Some(viewer) = &self.visual_viewer else { return Err(endpoint_unavailable()) };
        let named = (1..=256).contains(&visual_id.len())
            && visual_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
        if !named {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The visual identifier is invalid.", 400));
        }
        let chat = self.chat(chat_id)?;
        let unavailable = || HostError::service(ErrorCode::NotFound, "This visual is unavailable.", 404);
        let messages = chat.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let found = messages
            .iter()
            .filter_map(Value::as_object)
            .find_map(|message| message_visual(message, visual_id).map(|visual| (message, visual)));
        let Some((message, visual)) = found else { return Err(unavailable()) };
        let source = match visual {
            MessageVisual::Html { title, layout } => {
                let html = (viewer.html_for)(chat_id.to_owned(), visual_id.to_owned()).await?;
                let html = html.filter(|html| !html.is_empty()).ok_or_else(unavailable)?;
                VisualViewerSource::Html { title, html, layout }
            }
            MessageVisual::Ui { title, layout, visual } => {
                let stored = aiden_chats::message_fields::safe_stored_attachments(message.get("attachments"));
                // Stored images carry no bytes in the chat; read them back first so the same
                // eligibility rules as the desktop apply.
                let images = message_visual_images(&visual, &self.with_image_bytes(stored.unwrap_or_default()));
                VisualViewerSource::Ui { title, visual, attachments: images, layout }
            }
        };
        (viewer.render)(source, appearance).await.map_err(|error| match error {
            HostError::Service(_) => error,
            _ => unavailable(),
        })
    }

    /// `browserRecording(chatId, recordingId)`: the MIME type and bytes of a video one of this
    /// chat's own timelines names, saved or still running, so a device that may read one chat
    /// can't read another chat's recordings.
    pub async fn browser_recording(&self, chat_id: &str, recording_id: &str) -> HostResult<(String, Vec<u8>)> {
        let Some(recordings) = &self.browser_recordings else { return Err(endpoint_unavailable()) };
        if !aiden_generation_core::recaps::is_browser_recording_id(Some(&recording_id.into())) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The recording identifier is invalid.", 400));
        }
        let chat = self.chat(chat_id)?;
        let unavailable =
            || HostError::service(ErrorCode::NotFound, "This recording is no longer on your computer.", 404);
        let named = chat.get("messages").and_then(Value::as_array).is_some_and(|messages| {
            messages
                .iter()
                .filter_map(Value::as_object)
                .any(|message| aiden_remote_host::chats::message_names_recording(message, recording_id))
        });
        if !named && !recordings.named_by_live_run.as_ref().is_some_and(|live| live(chat_id, recording_id)) {
            return Err(unavailable());
        }
        (recordings.read)(recording_id.to_owned()).await.ok().flatten().ok_or_else(unavailable)
    }

    /// Wires the summary rows' live state, read markers and triage (the app's shared stores).
    #[must_use]
    pub fn with_summary_sources(mut self, sources: SummarySources) -> Self {
        self.summary = Some(sources);
        self
    }

    /// Wires the app's image-artifact recovery state (`imageArtifactRecoveryPending`/`Unavailable`).
    #[must_use]
    pub fn with_image_artifacts(mut self, state: Arc<dyn Fn(&str) -> ImageArtifactState + Send + Sync>) -> Self {
        self.image_artifacts = Some(state);
        self
    }

    /// Wires the one-use attachment store (`options.attachments`); a fresh one is used otherwise.
    #[must_use]
    pub fn with_attachments(mut self, attachments: AttachmentStore) -> Self {
        self.attachments = attachments;
        self
    }

    /// The one-use attachment store this service spends uploads from.
    pub fn attachments(&self) -> &AttachmentStore {
        &self.attachments
    }

    /// `uploadAttachment(deviceId, chatId, input)`: the chat lookup is fenced, so a device
    /// revocation or chat deletion that lands while it runs refuses the upload.
    pub fn upload_attachment(&self, device_id: &str, chat_id: &str, input: &Value) -> HostResult<Value> {
        let id = safe_id(chat_id, "chat")?;
        let lease = self.attachments.begin_upload(device_id, &id)?;
        let result = self
            .chat(&id)
            .and_then(|_| lease.assert_current())
            .and_then(|()| self.attachments.upload(device_id, &id, input));
        lease.release();
        result
    }

    /// `removeAttachment(deviceId, chatId, attachmentId)`.
    pub fn remove_attachment(&self, device_id: &str, chat_id: &str, attachment_id: &str) -> HostResult<()> {
        self.chat(chat_id)?;
        self.attachments.remove(device_id, &safe_id(chat_id, "chat")?, attachment_id)
    }

    /// `revokeDevice(deviceId)`: the device's uploads and in-flight upload leases go with it.
    pub fn revoke_device(&self, device_id: &str) {
        self.attachments.revoke_device(device_id);
    }

    fn title_pending(&self, chat_id: &str) -> bool {
        self.summary.as_ref().is_some_and(|sources| (sources.title_pending)(chat_id))
    }

    /// Whether this host records chat read markers (`chat-read-state-v1`).
    pub fn supports_read_markers(&self) -> bool {
        self.summary.as_ref().is_some_and(|sources| sources.markers.is_some())
    }

    /// Whether this host keeps Inbox triage (`chat-triage-v1`).
    pub fn supports_triage(&self) -> bool {
        self.summary.as_ref().is_some_and(|sources| sources.triage.is_some())
    }

    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    fn chat(&self, chat_id: &str) -> HostResult<Object> {
        let id = safe_id(chat_id, "chat")?;
        let chat = match self.deps.store.get(&id)? {
            Some(chat) if chat.get("id").and_then(Value::as_str) == Some(id.as_str()) => chat,
            _ => return Err(not_found_chat()),
        };
        let state = self.image_artifacts.as_ref().map(|probe| probe(&id)).unwrap_or_default();
        if state.unavailable {
            return Err(ServiceError::new(
                ErrorCode::OperationInProgress,
                "This chat is waiting for image-artifact storage repair on your computer.",
                409,
            )
            .retryable()
            .into());
        }
        if state.pending {
            return Err(ServiceError::new(
                ErrorCode::OperationInProgress,
                "This chat is still recovering an interrupted image response.",
                409,
            )
            .retryable()
            .into());
        }
        Ok(chat)
    }

    /// `classify(chatId)`: the chat's surface, without reading its transcript.
    pub fn classify(&self, chat_id: &str) -> HostResult<Classification> {
        let id = safe_id(chat_id, "chat")?;
        let metadata = self.deps.store.list_all()?;
        let meta = metadata
            .iter()
            .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id.as_str()))
            .ok_or_else(not_found_chat)?;
        let surface = aiden_chats::contracts::chat_surface(meta);
        if !matches!(surface, "regular" | "bot" | "assistant") {
            return Err(not_found_chat());
        }
        let bot_id = meta.get("botId").and_then(Value::as_str).map(str::to_owned);
        if let Some(bot_id) = &bot_id
            && let Some(exists) = &self.bots.exists
            && !exists(bot_id)?
        {
            return Err(not_found_chat());
        }
        Ok(Classification { bot_id })
    }

    /// `isListedChat(chatId)`: true when `listSummaries` would show this chat (an ordinary chat
    /// with a safe id, workspace and timestamps; never a Bot, assistant or feature-owned chat).
    /// Transcript-free: one read of the metadata index. (NOTE R-sched-B: additive, for the MCP tools.)
    pub fn is_listed_chat(&self, chat_id: &str) -> HostResult<bool> {
        let id = safe_id(chat_id, "chat")?;
        let metadata = self.deps.store.list_all()?;
        Ok(metadata
            .iter()
            .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id.as_str()))
            .is_some_and(|entry| safe_summary_metadata(entry).is_some()))
    }

    /// `hasRecordedRequest(deviceId, target, key)`: true when this device already made this create
    /// (`chat_id: None`) or turn (`chat_id: Some`) request under `key`, so repeating it replays the
    /// recorded answer. (NOTE R-sched-B: additive, for the MCP tools.)
    pub fn has_recorded_request(&self, device_id: &str, chat_id: Option<&str>, key: &str) -> bool {
        let scope = match chat_id {
            None => OperationScope::new(device_id, "POST /chats", "chat-registry", key),
            Some(chat_id) => {
                let Ok(resource) = safe_id(chat_id, "chat") else { return false };
                OperationScope::new(device_id, "POST /chats/{id}/turns", &resource, key)
            }
        };
        self.idempotency.holds(&scope)
    }

    /// `list(workspaceId?)`.
    pub fn list(&self, workspace_id: Option<&str>) -> HostResult<Value> {
        if let Some(workspace_id) = workspace_id {
            safe_id(workspace_id, "workspace")?;
        }
        let mut chats = Vec::new();
        for entry in self.deps.store.list_regular(workspace_id)? {
            let Some(id) = entry.get("id").and_then(Value::as_str) else { continue };
            let chat = self.chat(id)?;
            chats.push(project_chat_with(&chat, self.title_pending(id))?);
        }
        let mut out = Object::new();
        out.insert("chats", Value::Array(chats));
        Ok(Value::Object(out))
    }

    /// `get(chatId)`.
    pub fn get(&self, chat_id: &str) -> HostResult<Value> {
        let chat = self.chat(chat_id)?;
        project_chat_with(&chat, self.title_pending(chat_id))
    }

    /// `messagesWindow(chatId, input)`.
    pub fn messages_window(&self, chat_id: &str, before: Option<&str>, limit: u32) -> HostResult<Value> {
        let chat = self.chat(chat_id)?;
        project_messages_window_with(&chat, before, limit, self.title_pending(chat_id))
    }

    /// `markRead(chatId, input)`: records that the device displayed the chat up to a message.
    pub fn mark_read(&self, chat_id: &str, through_message_id: Option<&str>) -> HostResult<()> {
        let id = safe_id(chat_id, "chat")?;
        let Some(markers) = self.summary.as_ref().and_then(|sources| sources.markers.as_ref()) else {
            return Err(HostError::service(
                ErrorCode::NotFound,
                "Chat read state is not available on this computer.",
                404,
            ));
        };
        let Some(chat) =
            self.deps.store.get(&id)?.filter(|chat| chat.get("id").and_then(Value::as_str) == Some(id.as_str()))
        else {
            // An unknown chat is a harmless no-op: markers only move forward.
            return Ok(());
        };
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(through_at) = aiden_chats::read_markers::chat_read_through_at(&messages, through_message_id) else {
            return Ok(());
        };
        let visible =
            |message: &Value| matches!(message.get("role").and_then(Value::as_str), Some("user" | "assistant"));
        let sequence = match through_message_id {
            None => messages.iter().rposition(visible).map(|index| index as f64),
            Some(wanted) => messages
                .iter()
                .position(|message| message.get("id").and_then(Value::as_str) == Some(wanted))
                .map(|index| index as f64),
        };
        markers
            .mark_read(&id, through_at, sequence)
            .map_err(|_| HostError::msg("Aiden could not save the read state."))?;
        Ok(())
    }

    /// `rename(chatId, revision, input)`: only while `revision` still matches.
    pub fn rename(&self, chat_id: &str, revision: &str, input: &Value) -> HostResult<Value> {
        let title = parse_title(input)?;
        let id = safe_id(chat_id, "chat")?;
        let updated = self.deps.store.rename(&id, &title, revision)?;
        project_chat_with(&updated, self.title_pending(&id))
    }

    /// `remove(chatId, revision)`: a Bot's persistent chat is never reachable here. A landed
    /// delete runs the shared deletion's Inbox cleanup: the chat's read marker and triage go
    /// with it (best effort, as TS's fire-and-forget `inboxState` removal).
    pub fn remove(&self, chat_id: &str, revision: &str) -> HostResult<()> {
        let classification = self.classify(chat_id)?;
        if classification.bot_id.is_some() {
            return Err(not_found_chat());
        }
        let id = safe_id(chat_id, "chat")?;
        self.deps.store.remove(&id, revision)?;
        if let Some(sources) = self.summary.as_ref() {
            if let Some(markers) = sources.markers.as_ref() {
                markers.remove(&id).ok();
            }
            if let Some(triage) = sources.triage.as_ref() {
                triage.remove(&id).ok();
            }
        }
        Ok(())
    }

    /// `setTriage(deviceId, chatId, key, input)`: Pin, Done or Snooze under an idempotency key,
    /// refusing a stale `ifRevision` with the current one.
    pub async fn set_triage(&self, device_id: &str, chat_id: &str, key: &str, input: &Value) -> HostResult<Value> {
        let Some(triage) = self.summary.as_ref().and_then(|sources| sources.triage.clone()) else {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let resource_id = safe_id(chat_id, "chat")?;
        let (patch, if_revision) = parse_chat_triage(input)?;
        let classification = self.classify(chat_id)?;
        if classification.bot_id.is_some() {
            return Err(not_found_chat());
        }
        let scope = OperationScope::new(device_id, "POST /chats/{id}/triage", &resource_id, key);
        let fingerprint = triage_fingerprint(&patch, if_revision);
        self.execute(scope, fingerprint, async {
            let result = triage
                .set(&resource_id, &patch, if_revision)
                .map_err(|_| ActionError::Failed(HostError::msg("Aiden could not save the chat triage.")))?;
            match result {
                aiden_chats::triage::TriageResult::Ok(entry) => Ok(project_chat_triage(&resource_id, Some(&entry))),
                aiden_chats::triage::TriageResult::RevisionConflict { current_revision, .. } => {
                    Err(ActionError::Failed(
                        ServiceError::new(ErrorCode::RevisionConflict, "The chat changed since this was read.", 409)
                            .detail("currentRevision", format!("{current_revision}"))
                            .into(),
                    ))
                }
                aiden_chats::triage::TriageResult::Invalid => Err(ActionError::Failed(HostError::service(
                    ErrorCode::InvalidRequest,
                    "The chat triage request is invalid.",
                    400,
                ))),
            }
        })
        .await
    }

    /// `attachmentContent(chatId, attachmentId)`: an authenticated image from a visible message.
    pub fn attachment_content(&self, chat_id: &str, attachment_id: &str) -> HostResult<AttachmentContent> {
        safe_id(chat_id, "chat")?;
        if !(1..=256).contains(&attachment_id.len())
            || !attachment_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The attachment identifier is invalid.", 400));
        }
        let chat = self.chat(chat_id)?;
        let mut matches = Vec::new();
        for message in chat.get("messages").and_then(Value::as_array).into_iter().flatten() {
            if !matches!(message.get("role").and_then(Value::as_str), Some("user" | "assistant")) {
                continue;
            }
            let attachments =
                aiden_chats::message_fields::safe_stored_attachments(message.get("attachments")).unwrap_or_default();
            for attachment in attachments.iter().filter_map(Value::as_object) {
                let id = attachment.get("id").and_then(Value::as_str).unwrap_or_default();
                if aiden_remote_host::chats::projected_attachment_id(id) == attachment_id {
                    matches.push(attachment.clone());
                }
            }
        }
        let unavailable = || HostError::service(ErrorCode::NotFound, "This image is unavailable.", 404);
        let [attachment] = matches.as_slice() else { return Err(unavailable()) };
        if attachment.get("kind").and_then(Value::as_str) != Some("image") {
            return Err(unavailable());
        }
        let mime = attachment.get("mimeType").and_then(Value::as_str).unwrap_or_default();
        if !matches!(mime, "image/png" | "image/jpeg") {
            return Err(unavailable());
        }
        let size = attachment.get("size").and_then(Value::as_f64).unwrap_or(0.0);
        if !(1.0..=aiden_shared::attachment_contract::MAX_INLINE_IMAGE_BYTES as f64).contains(&size)
            || size.fract() != 0.0
        {
            return Err(unavailable());
        }
        let bytes = match attachment.get("data").and_then(Value::as_str) {
            Some(data) => {
                use base64::Engine as _;
                base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| unavailable())?
            }
            None => {
                let sha256 = attachment.get("sha256").and_then(Value::as_str).unwrap_or_default();
                self.deps.store.read_image(sha256, size as u64)?.ok_or_else(unavailable)?
            }
        };
        if bytes.is_empty()
            || bytes.len() as u64 > aiden_shared::attachment_contract::MAX_INLINE_IMAGE_BYTES
            || bytes.len() as f64 != size
            || !image_bytes_match_mime(&bytes, mime)
            || !remote_image_has_complete_trailer(&bytes, mime)
        {
            return Err(unavailable());
        }
        Ok(AttachmentContent {
            bytes,
            mime_type: mime.to_owned(),
            sha256: attachment.get("sha256").and_then(Value::as_str).map(str::to_owned),
        })
    }

    fn active_chat_ids(&self, ids: &[String]) -> (HashSet<String>, HashSet<String>) {
        let active = ids.iter().filter(|id| self.deps.turns.is_busy(id)).cloned().collect();
        let approvals =
            ids.iter().filter(|id| self.deps.streams.pending_approval_for_chat(id).is_some()).cloned().collect();
        (active, approvals)
    }

    fn freeze(&self, rows: Vec<Object>) -> Vec<Value> {
        let ids: Vec<String> =
            rows.iter().filter_map(|r| r.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
        let (busy, pending_approvals) = self.active_chat_ids(&ids);
        let sources = self.summary.as_ref();
        let supplied_active = sources.map(|s| (s.active)()).unwrap_or_default();
        let supplied_approvals = sources.map(|s| (s.approvals)()).unwrap_or_default();
        let active = if supplied_active.is_empty() { busy } else { supplied_active };
        let approvals = if supplied_approvals.is_empty() { pending_approvals } else { supplied_approvals };
        let inputs = sources.map(|s| (s.inputs)()).unwrap_or_default();
        let empty = HashSet::new();
        let title_pending = |id: &str| sources.is_some_and(|s| (s.title_pending)(id));
        let run_times = |id: &str| sources.and_then(|s| (s.run_times)(id));
        // A marker or triage read failure leaves those fields out rather than failing the list.
        let markers = sources.and_then(|s| s.markers.as_ref()).and_then(|store| store.snapshot().ok());
        let triage = sources.and_then(|s| s.triage.as_ref()).and_then(|store| store.snapshot().ok());
        summarize_safe_rows(
            rows,
            &SummarySignals {
                title_pending: &title_pending,
                active: &active,
                approvals: &approvals,
                inputs: if inputs.is_empty() { &empty } else { &inputs },
                run_times: &run_times,
                triage: triage.as_ref(),
                markers: markers.as_ref(),
                now: self.now(),
            },
        )
    }

    fn prune(&self, snapshots: &mut VecDeque<Snapshot>, now: Option<i64>) {
        if let Some(now) = now {
            snapshots.retain(|s| s.expires_at > now);
        }
        while snapshots.len() > MAX_SUMMARY_SNAPSHOTS {
            snapshots.pop_front();
        }
    }

    fn sign(&self, encoded: &str) -> Vec<u8> {
        let mut mac = match hmac::Hmac::<sha2::Sha256>::new_from_slice(&self.cursor_secret) {
            Ok(mac) => mac,
            Err(_) => return Vec::new(),
        };
        mac.update(encoded.as_bytes());
        mac.finalize().into_bytes().to_vec()
    }

    fn encode_cursor(&self, snapshot_id: &str, expires_at: i64, offset: usize) -> String {
        let payload = aiden_json::json!({
            "v": 1,
            "snapshotId": snapshot_id,
            "offset": offset as f64,
            "expiresAt": expires_at as f64,
        });
        let encoded = b64url(aiden_json::to_string(&payload).as_bytes());
        let signature = b64url(&self.sign(&encoded));
        format!("cur_{encoded}.{signature}")
    }

    fn decode_cursor(&self, value: &str) -> HostResult<(String, usize)> {
        if value.len() > aiden_remote_proto::CHAT_SUMMARY_MAX_CURSOR_LENGTH {
            return Err(cursor_invalid());
        }
        let body = value.strip_prefix("cur_").ok_or_else(cursor_invalid)?;
        let (encoded, signature) = body.split_once('.').ok_or_else(cursor_invalid)?;
        let b64 = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !(1..=384).contains(&encoded.len()) || !b64(encoded) || signature.len() != 43 || !b64(signature) {
            return Err(cursor_invalid());
        }
        let expected = self.sign(encoded);
        let supplied =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(signature).map_err(|_| cursor_invalid())?;
        if supplied.len() != expected.len()
            || b64url(&supplied) != signature
            || !aiden_remote_crypto::constant_time_eq(&supplied, &expected)
        {
            return Err(cursor_invalid());
        }
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded).map_err(|_| cursor_invalid())?;
        let text = String::from_utf8(decoded).map_err(|_| cursor_invalid())?;
        let parsed = aiden_json::parse(&text).map_err(|_| cursor_invalid())?;
        let record = parsed.as_object().ok_or_else(cursor_invalid)?;
        let mut keys: Vec<&str> = record.keys().map(String::as_str).collect();
        keys.sort_unstable();
        if keys != ["expiresAt", "offset", "snapshotId", "v"] {
            return Err(cursor_invalid());
        }
        let now = self.now();
        let mut snapshots = lock(&self.snapshots);
        self.prune(&mut snapshots, Some(now));
        let safe = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|n| n.fract() == 0.0 && n.abs() < 9e15);
        let snapshot_id = record.get("snapshotId").and_then(Value::as_str).unwrap_or_default();
        let offset = safe(record.get("offset"));
        let expires_at = safe(record.get("expiresAt"));
        let id_ok = snapshot_id.len() == 24 && b64(snapshot_id);
        let (Some(offset), Some(expires_at), true, Some(1.0)) =
            (offset, expires_at, id_ok, record.get("v").and_then(Value::as_f64))
        else {
            return Err(cursor_expired());
        };
        if offset < 1.0 || expires_at as i64 <= now {
            return Err(cursor_expired());
        }
        let snapshot = snapshots.iter().find(|s| s.id == snapshot_id).ok_or_else(cursor_expired)?;
        if snapshot.expires_at != expires_at as i64 || offset as usize > snapshot.summaries.len() {
            return Err(cursor_expired());
        }
        Ok((snapshot_id.to_owned(), offset as usize))
    }

    /// `listSummaries(limit, cursor?)`.
    /// Every listed chat's summary and the safe ids of Bot chats, for the host feed (TS
    /// `hostFeedChats`): one metadata read, frozen like a summary page but never paged, so a
    /// host with more chats than one summary page still announces all of them.
    pub fn host_feed_chats(&self) -> HostResult<(Vec<Value>, HashSet<String>)> {
        let metadata = self.deps.store.list_summary_metadata()?;
        let bot_chat_ids = metadata
            .iter()
            .filter(|meta| aiden_chats::contracts::chat_surface(meta) == "bot")
            .filter_map(|meta| meta.get("id").and_then(Value::as_str))
            .filter(|id| aiden_remote_host::chats::is_safe_id(id))
            .map(str::to_owned)
            .collect();
        Ok((self.freeze(safe_summary_rows(&metadata)), bot_chat_ids))
    }

    pub fn list_summaries(&self, limit: u32, cursor: Option<&str>) -> HostResult<Value> {
        if !(1..=aiden_remote_proto::CHAT_SUMMARY_MAX_LIMIT).contains(&limit) {
            return Err(HostError::service(
                ErrorCode::InvalidRequest,
                format!("The chat summary limit must be between 1 and {}.", aiden_remote_proto::CHAT_SUMMARY_MAX_LIMIT),
                400,
            ));
        }
        let limit = limit as usize;
        let (snapshot_id, offset) = match cursor {
            Some(cursor) => self.decode_cursor(cursor)?,
            None => {
                let summaries = self.freeze(safe_summary_rows(&self.deps.store.list_summary_metadata()?));
                let id = b64url(&self.deps.random.bytes(18).map_err(|_| HostError::msg("randomness"))?);
                let now = self.now();
                let mut snapshots = lock(&self.snapshots);
                self.prune(&mut snapshots, Some(now));
                snapshots.push_back(Snapshot {
                    id: id.clone(),
                    expires_at: now + SUMMARY_CURSOR_TTL_MS,
                    summaries,
                    pages: Vec::new(),
                });
                (id, 0)
            }
        };
        let current_ids: Option<HashSet<String>> = match cursor {
            Some(_) => Some(
                self.deps
                    .store
                    .list_summary_metadata()?
                    .iter()
                    .filter_map(safe_summary_metadata)
                    .filter_map(|row| row.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect(),
            ),
            None => None,
        };
        let mut snapshots = lock(&self.snapshots);
        let position = snapshots.iter().position(|s| s.id == snapshot_id).ok_or_else(cursor_expired)?;
        let page_key = format!("{offset}:{limit}");
        let (page, expires_at) = {
            let snapshot = &mut snapshots[position];
            let cached = snapshot.pages.iter().find(|(key, _)| *key == page_key).map(|(_, page)| page.clone());
            let page = match cached {
                Some(page) => page,
                None => {
                    let page = match &current_ids {
                        None => {
                            let next = snapshot.summaries.len().min(offset + limit);
                            Page {
                                summaries: snapshot.summaries[offset.min(next)..next].to_vec(),
                                next_offset: (next < snapshot.summaries.len()).then_some(next),
                            }
                        }
                        Some(current) => {
                            let has =
                                |v: &Value| v.get("id").and_then(Value::as_str).is_some_and(|id| current.contains(id));
                            let mut summaries = Vec::new();
                            let mut next = offset;
                            while next < snapshot.summaries.len() && summaries.len() < limit {
                                let summary = &snapshot.summaries[next];
                                next += 1;
                                if has(summary) {
                                    summaries.push(summary.clone());
                                }
                            }
                            let more = snapshot.summaries[next..].iter().any(has);
                            Page { summaries, next_offset: more.then_some(next) }
                        }
                    };
                    snapshot.pages.push((page_key, page.clone()));
                    page
                }
            };
            (page, snapshot.expires_at)
        };
        // A one-page first read keeps no snapshot.
        if cursor.is_none() && page.next_offset.is_none() {
            snapshots.remove(position);
        }
        self.prune(&mut snapshots, None);
        drop(snapshots);
        let mut out = Object::new();
        out.insert("summaries", Value::Array(page.summaries));
        if let Some(next) = page.next_offset {
            out.insert("nextCursor", self.encode_cursor(&snapshot_id, expires_at, next).into());
        }
        Ok(Value::Object(out))
    }

    async fn execute(
        &self,
        scope: OperationScope,
        input: Value,
        action: impl Future<Output = Result<Value, ActionError>>,
    ) -> HostResult<Value> {
        self.idempotency.execute(&scope, &input, action).await.map_err(ledger_error)
    }

    /// `resolve(providerId?, modelId?)` over the projected catalog.
    pub fn resolve(
        &self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
    ) -> HostResult<(String, String, Vec<String>)> {
        self.resolve_selection(provider_id, model_id).map(|s| (s.provider_id, s.model_id, s.thinking_levels))
    }

    /// `contextPressure`'s pricing: a pick the host has configured, or TS's own refusal.
    fn resolve_configured(
        &self,
        provider_id: &str,
        model_id: &str,
        pinned_gemini: bool,
    ) -> HostResult<(String, String)> {
        self.resolve_selection_with(Some(provider_id), Some(model_id), pinned_gemini)
            .map(|s| (s.provider_id, s.model_id))
            .map_err(|_| {
                HostError::service(
                    ErrorCode::InvalidRequest,
                    "That provider and model are not available on this computer.",
                    400,
                )
            })
    }

    fn resolve_selection(&self, provider_id: Option<&str>, model_id: Option<&str>) -> HostResult<Selection> {
        self.resolve_selection_with(provider_id, model_id, false)
    }

    /// `models.resolve(providerId, modelId, { allowExistingPinnedGemini })`: the port's refusals
    /// (agent harness, transcription-only Gemini) come first, as in TS.
    fn resolve_selection_with(
        &self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
        allow_existing_pinned_gemini: bool,
    ) -> HostResult<Selection> {
        if let Some(provider_id) = provider_id {
            self.deps.models.refuse_selection(provider_id, allow_existing_pinned_gemini)?;
        }
        let unavailable = || {
            HostError::service(
                ErrorCode::InvalidRequest,
                "Choose a configured Aiden provider and model before starting this turn.",
                400,
            )
        };
        let projection = self.deps.models.list().map_err(|_| unavailable())?;
        let providers = projection.get("providers").and_then(Value::as_array).cloned().unwrap_or_default();
        let defaults = projection.get("defaults");
        let default_provider = defaults.and_then(|d| d.get("providerId")).and_then(Value::as_str);
        let default_model = defaults.and_then(|d| d.get("modelId")).and_then(Value::as_str);
        let wanted_provider = provider_id.or(default_provider).ok_or_else(unavailable)?;
        let provider = providers
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(wanted_provider))
            .ok_or_else(unavailable)?;
        let wanted_model = model_id.or(default_model).ok_or_else(unavailable)?;
        let model = provider
            .get("models")
            .and_then(Value::as_array)
            .and_then(|models| models.iter().find(|m| m.get("id").and_then(Value::as_str) == Some(wanted_model)))
            .ok_or_else(unavailable)?;
        let levels = model
            .get("thinkingLevels")
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        Ok(Selection {
            provider_id: wanted_provider.to_owned(),
            model_id: wanted_model.to_owned(),
            thinking_levels: levels,
            supports_images: model.get("supportsImages").and_then(Value::as_bool) == Some(true),
        })
    }

    /// `create(deviceId, key, input)`.
    pub async fn create(&self, device_id: &str, key: &str, input: &Value) -> HostResult<Value> {
        let parsed = parse_create(input)?;
        let canonical = parsed.canonical();
        let scope = OperationScope::new(device_id, "POST /chats", "chat-registry", key);
        self.execute(scope, canonical, async {
            let selection = if parsed.provider_id.is_some() || parsed.model_id.is_some() {
                Some(
                    self.resolve(parsed.provider_id.as_deref(), parsed.model_id.as_deref())
                        .map_err(ActionError::Failed)?,
                )
            } else {
                None
            };
            // `reportAnalytics`: an outside MCP app's chat is never counted, a lead chat's
            // started chat records its lead instead, and a phone's is counted.
            let report_analytics = !device_id.starts_with("chat:")
                && match &self.analytics.device_reports {
                    Some(lookup) => lookup(device_id).await,
                    None => true,
                };
            // A chat a lead chat (or a Bot's conversation) starts records its lead, once.
            let started_by = match chat_audience_lead(device_id) {
                None => None,
                Some(lead) => {
                    let lead_bot = match &self.bots.bot_of_chat {
                        Some(bot_of_chat) => bot_of_chat(lead.to_owned()).await.map_err(ActionError::Failed)?,
                        None => None,
                    };
                    let mut record = Object::new();
                    record.insert("version", Value::from(1));
                    match lead_bot.filter(|bot_id| !bot_id.is_empty()) {
                        Some(bot_id) => {
                            record.insert("kind", "bot".into());
                            record.insert("botId", bot_id.into());
                        }
                        None => {
                            record.insert("kind", "chat".into());
                        }
                    }
                    record.insert("chatId", lead.into());
                    record.insert("at", Value::from(self.now() as f64));
                    Some(Value::Object(record))
                }
            };
            let create_options = ChatCreateOptions { report_analytics, started_by };
            let created = self
                .assigning_no_workspace(|| {
                    // Only a phone that knows the Chats group (revision 51) asks for a folder of
                    // its own; an older phone keeps the workspace it named, as it always has.
                    let workspace_id = match (&self.no_workspace, parsed.no_workspace) {
                        (Some(no_workspace), true) => (no_workspace.target)(&parsed.workspace_id)?,
                        _ => parsed.workspace_id.clone(),
                    };
                    let created = self.deps.store.create_with(
                        &workspace_id,
                        selection.as_ref().map(|s| s.0.as_str()),
                        selection.as_ref().map(|s| s.1.as_str()),
                        &create_options,
                    );
                    if created.is_err()
                        && workspace_id != parsed.workspace_id
                        && let Some(no_workspace) = &self.no_workspace
                    {
                        // Best effort, as TS's `.catch(() => undefined)`.
                        (no_workspace.release)(&workspace_id).ok();
                    }
                    created
                })
                .map_err(|_| {
                    ActionError::Failed(HostError::service(
                        ErrorCode::InternalError,
                        "Aiden could not create the chat.",
                        500,
                    ))
                })?;
            let created_id = created.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let projected =
                project_chat_with(&created, self.title_pending(&created_id)).map_err(ActionError::Failed)?;
            Ok(projected)
        })
        .await
    }

    /// `startTurn(deviceId, chatId, key, input)`.
    pub async fn start_turn(&self, device_id: &str, chat_id: &str, key: &str, input: &Value) -> HostResult<Value> {
        let parsed = parse_turn(input)?;
        if self.bots.durable_sessions.as_ref().is_some_and(|durable| durable())
            && str_of(&self.chat(chat_id)?, "botId").is_some()
        {
            return Err(HostError::service(ErrorCode::InvalidRequest, LEGACY_BOT_TURN_MESSAGE, 400));
        }
        // A `skill` turn needs the device's negotiated `skills:invoke` grant before anything runs.
        if parsed.skill.is_some() && !self.device_supports_skill_invocation(device_id).await {
            return Err(crate::devices::capability_denied());
        }
        let resource = safe_id(chat_id, "chat")?;
        let scope = OperationScope::new(device_id, "POST /chats/{id}/turns", &resource, key);
        self.execute(scope, parsed.canonical(), async {
            let failed = ActionError::Failed;
            let chat = self.chat(chat_id).map_err(failed)?;
            let bot_id = str_of(&chat, "botId");
            self.refuse_if_bot_paused(bot_id.as_deref()).await?;
            if let Some(refusal) = &self.spending_refusal
                && let Some(line) = refusal(chat_id.to_owned(), bot_id.clone()).await.map_err(failed)?
                && !line.is_empty()
            {
                // Nothing ran, so the same key runs once more is allowed.
                return Err(ActionError::NotExecuted(HostError::service(ErrorCode::OperationStale, line, 409)));
            }
            let requested_provider = parsed.provider_id.clone().or_else(|| str_of(&chat, "providerId"));
            let requested_model = parsed.model_id.clone().or_else(|| str_of(&chat, "model"));
            // A chat already pinned to a Google model keeps running under transcription-only Gemini.
            let preserves_pinned_gemini = str_of(&chat, "providerId").as_deref() == Some("google")
                && requested_provider == str_of(&chat, "providerId")
                && requested_model == str_of(&chat, "model");
            let Selection { provider_id, model_id, thinking_levels: levels, supports_images } = self
                .resolve_selection_with(
                    requested_provider.as_deref(),
                    requested_model.as_deref(),
                    preserves_pinned_gemini,
                )
                .map_err(failed)?;
            let mut supports_companion_images = false;
            let mut bot_audience_id = None;
            if let Some(bot_id) = &bot_id {
                let saved = |key: &str| str_of(&chat, key).filter(|value| !value.is_empty());
                if saved("providerId").as_deref() != Some(provider_id.as_str())
                    || saved("model").as_deref() != Some(model_id.as_str())
                {
                    return Err(ActionError::Failed(HostError::service(
                        ErrorCode::InvalidRequest,
                        "This Bot uses its saved AI connection and model. Reload it before sending.",
                        400,
                    )));
                }
                let Some(preflight) = &self.bots.turn_preflight else {
                    return Err(ActionError::Failed(HostError::msg("Bot turn authority is unavailable.")));
                };
                let audience_id = self.bot_audience_for(device_id);
                let request = BotTurnAuthorityRequest {
                    audience_id: audience_id.clone(),
                    bot_id: bot_id.clone(),
                    chat_id: chat_id.to_owned(),
                    provider_id: provider_id.clone(),
                    model: model_id.clone(),
                };
                supports_companion_images = preflight(request).await.map_err(failed)?;
                bot_audience_id = Some(audience_id);
            }
            // Revision 70: a slider device echoes the chat's saved level, which the desktop may
            // have saved unfitted. It runs at the level the model offers, as on the desktop;
            // other devices keep the strict check.
            let holds_agent_slider =
                self.agent_slider.as_ref().is_some_and(|slider| (slider.device_supports)(device_id));
            if !holds_agent_slider
                && let Some(level) = &parsed.thinking_level
                && !levels.is_empty()
                && !levels.contains(level)
            {
                return Err(ActionError::Failed(HostError::service(
                    ErrorCode::InvalidRequest,
                    "That thinking level is unavailable.",
                    400,
                )));
            }
            let turn_thinking_level = match (&parsed.thinking_level, holds_agent_slider) {
                (Some(level), true) => {
                    let offered: Vec<String> = levels
                        .iter()
                        .filter(|level| aiden_shared::generation_thinking::is_generation_thinking_level(level))
                        .cloned()
                        .collect();
                    fitted_thinking_level(&provider_id, &offered, Some(level))
                }
                (level, _) => level.clone(),
            };
            if self
                .attachments
                .requires_image_input(device_id, chat_id, parsed.attachment_ids.as_ref())
                .map_err(failed)?
                && !supports_images
                && !supports_companion_images
            {
                let message = if chat.get("botId").is_some() {
                    "This Bot needs an image model before it can read photos. Open Edit Bot, choose Image Understanding, then try again."
                } else {
                    "The selected model can’t read images. Choose an image-capable model, then try again."
                };
                return Err(ActionError::Failed(HostError::service(ErrorCode::InvalidRequest, message, 400)));
            }
            let turn_id = format!("turn_{}", (self.deps.uuid)());
            let stream_id = format!("stream_{}", (self.deps.uuid)());
            let owner = self.deps.streams.create(device_id, &stream_id, chat_id, &turn_id).map_err(failed)?;
            let busy = || {
                HostError::service(ErrorCode::TurnAlreadyActive, "This chat already has a response in progress.", 409)
            };
            // Held through the append and the runner's start, then released: by then the
            // runner itself reports the chat busy.
            let claim = TurnClaim::try_new(&self.claims, chat_id);
            if claim.is_none() || self.deps.turns.is_busy(chat_id) {
                self.deps.streams.mark_start_error(device_id, &stream_id).ok();
                return Err(ActionError::Failed(busy()));
            }
            // Again now that this turn holds the chat. A pause recorded after this check is
            // enforced on the generation: it checks again once registered.
            if let Err(error) = self.refuse_if_bot_paused(bot_id.as_deref()).await {
                self.deps.streams.mark_start_error(device_id, &stream_id).ok();
                return Err(error);
            }
            // Revision 64: a chat whose workspace folder is gone is refused before anything is
            // stored, so the same send runs once the folder is back.
            if chat.get("botId").and_then(Value::as_str).is_none()
                && let Some(workspace_id) =
                    chat.get("workspaceId").and_then(Value::as_str).filter(|id| !id.is_empty())
                && let Some(port) = self.workspace_folder_refusal.clone()
                && let Some(refusal) = port(workspace_id).await
            {
                // Older phones refuse unknown detail keys, so only a device that negotiated
                // Continue in a new chat hears why and whether it can.
                let mut error = ServiceError::new(ErrorCode::WorkspaceUnavailable, refusal.message, 409);
                let device_supports_continue = flag(self.continue_in_new_chat.as_ref(), device_id).await;
                if device_supports_continue {
                    let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
                    let can_continue = self.supports_continue_in_new_chat()
                        && aiden_chats::fork::continue_in_new_chat_fork_point(&messages).is_some();
                    error = error.detail("reason", refusal.reason.as_str()).detail(
                        "canContinueInNewChat",
                        Value::Bool(can_continue),
                    );
                }
                self.deps.streams.mark_start_error(device_id, &stream_id).ok();
                return Err(ActionError::NotExecuted(HostError::Service(error)));
            }
            // Held, not spent, until the append runs: a refusal before it gives the uploads back
            // so the phone's resend under a fresh key can still use them.
            let taken = match parsed.attachment_ids.as_ref().map(|ids| self.attachments.reserve(device_id, chat_id, ids)) {
                None => None,
                Some(Ok(taken)) => Some(taken),
                Some(Err(error)) => {
                    self.deps.streams.mark_start_error(device_id, &stream_id).ok();
                    return Err(ActionError::Failed(error));
                }
            };
            let attachments = taken.as_ref().map(|taken| taken.attachments.clone()).unwrap_or_default();
            let message_id = format!("message_{}", (self.deps.uuid)());
            // A skill turn resolves its skill fresh while holding the workspace admission; every
            // refusal here gives the uploads back so the phone's resend can still use them.
            let prepared_skill = match &parsed.skill {
                None => None,
                Some(skill) => {
                    match self.prepare_skill_turn(&chat, skill, &parsed.text, &attachments, &message_id).await {
                        Ok(prepared) => Some(prepared),
                        Err(error) => {
                            if let Some(taken) = &taken {
                                taken.restore();
                            }
                            self.deps.streams.mark_start_error(device_id, &stream_id).ok();
                            return Err(ActionError::Failed(error));
                        }
                    }
                }
            };
            // A lead chat's started chat asks on the desktop card, which always reads questions.
            let is_lead_chat = chat_audience_lead(device_id).is_some();
            let question_prompts_unavailable = !(is_lead_chat || flag(self.question_prompts.as_ref(), device_id).await);
            // An outside MCP app has nobody to answer a card and is never offered `child_chats`.
            let approvals_unavailable = !is_lead_chat && flag(self.device_is_outside_app.as_ref(), device_id).await;
            let exclude_tool_names = approvals_unavailable.then(|| "child_chats".to_owned()).into_iter().collect();
            let created_at = self.now();
            let mut message = aiden_json::json!({
                "id": message_id.as_str(),
                "role": "user",
                "content": parsed.text.as_str(),
                "createdAt": created_at as f64,
            });
            if is_lead_chat && let Some(record) = message.as_object_mut() {
                record.insert("fromLeadChat", Value::Bool(true));
            }
            if !attachments.is_empty()
                && let Some(record) = message.as_object_mut()
            {
                record.insert("attachments", Value::Array(attachments.iter().cloned().map(Value::Object).collect()));
            }
            // The saved message keeps the user's own text plus the safe skill marker only.
            if let (Some(prepared), Some(record)) = (&prepared_skill, message.as_object_mut()) {
                record.insert(
                    "skill",
                    aiden_json::json!({
                        "version": 1,
                        "name": prepared.provenance.name.as_str(),
                        "source": prepared.provenance.source,
                    }),
                );
            }
            // Revision 70: a slider device's turn saves the level that runs as the chat's own stop
            // it chose, as the desktop composer does, only when the turn asks to and names that
            // stop's model, and the host keeps a slider. The level is saved in the message's own
            // write, so a refused send leaves none behind; a model without levels saves none.
            let saves_slider_selection = holds_agent_slider
                && parsed.save_selection
                && parsed.provider_id.is_some()
                && parsed.model_id.is_some()
                && !chat.contains_key("botId")
                && self.agent_slider.as_ref().and_then(|slider| slider.host_has.as_ref()).is_some_and(|has| has());
            let appended = if saves_slider_selection {
                self.deps.store.append_with_thinking_level(
                    chat_id,
                    &message,
                    &provider_id,
                    &model_id,
                    turn_thinking_level.as_deref(),
                )
            } else {
                self.deps.store.append(chat_id, &message, &provider_id, &model_id)
            };
            let saved = match appended {
                Ok(saved) => saved,
                Err(error) => {
                    if let Some(taken) = &taken {
                        // The append was attempted, so the message may hold them.
                        taken.commit();
                    }
                    self.deps.streams.mark_start_error(device_id, &stream_id).ok();
                    return Err(ActionError::Failed(error));
                }
            };
            if let Some(taken) = &taken {
                taken.commit();
            }
            // `reportSkillUsed`: a saved skill turn counts its skill once, after the message is durable.
            if let (Some(prepared), Some(sink)) = (&prepared_skill, &self.analytics.skill) {
                sink.report_skill_used(&aiden_skills::invocation::skill_used_event(&prepared.provenance));
            }
            // The person wrote in it, so a snoozed chat is back. Never blocks or fails the send;
            // Pin and Done are left alone.
            if let Some(triage) = self.summary.as_ref().and_then(|sources| sources.triage.as_ref()) {
                triage.wake(chat_id).ok();
            }
            // Revision 28: the Mac's Appearance setting, read once per turn; an unreadable setting
            // never costs the phone its turn.
            let inline_visuals = match &self.inline_visuals {
                Some(lookup) => lookup().await,
                None => None,
            };
            // `chat_message_sent`'s facts are decided from the turn that ran, before the fields
            // move into the start.
            let analytics_facts = (provider_id.clone(), model_id.clone(), turn_thinking_level.clone());
            let start = TurnStart {
                device_id: device_id.to_owned(),
                chat_id: chat_id.to_owned(),
                stream_id: stream_id.clone(),
                turn_id: turn_id.clone(),
                text: parsed.text.clone(),
                message_id: message_id.clone(),
                provider_id,
                model_id,
                thinking_level: turn_thinking_level,
                owner,
                attachments,
                skill: prepared_skill,
                question_prompts_unavailable,
                approvals_unavailable,
                inline_visuals,
                lead_chat_turn: is_lead_chat,
                exclude_tool_names,
            };
            // TS marks the stream running from `onTurnAccepted`, the runner's first act: the
            // status must land before the runner can publish an approval (which would otherwise
            // be overwritten back to running when `start` returns).
            self.deps.streams.mark_running(device_id, &stream_id).ok();
            let running = match bot_audience_id {
                Some(audience_id) => self.deps.turns.start_bot(start, audience_id),
                None => self.deps.turns.start(start),
            };
            let started = match running.await {
                Ok(()) => true,
                Err(TurnRefusal::Busy | TurnRefusal::Failed(_)) => {
                    // TS: once the message is saved, a generation that could not begin (or a
                    // provider setup failure) still answers with the one accepted message; its
                    // stream ends in an error, and the same key replays this answer.
                    self.deps.streams.mark_start_error(device_id, &stream_id).ok();
                    false
                }
            };
            // `chat_message_sent`: one person's message reached a running turn. A lead chat's
            // started chat and an outside MCP app are never product analytics, and a turn that
            // never started counts nothing.
            if started && !device_id.starts_with("chat:") {
                let reports =
                    match &self.analytics.device_reports { Some(lookup) => lookup(device_id).await, None => true };
                if reports && let Some(sink) = &self.analytics.sink {
                    let bot = chat.contains_key("botId");
                    let origin = if bot {
                        MessageOrigin::Bot
                    } else if matches!(&self.analytics.device_is_peer, Some(lookup) if lookup(device_id).await) {
                        MessageOrigin::Peer
                    } else {
                        MessageOrigin::Phone
                    };
                    let workspace_id = chat.get("workspaceId").and_then(Value::as_str).unwrap_or_default();
                    let in_workspace = !bot
                        && match &self.analytics.is_folder_workspace {
                            Some(lookup) => lookup(workspace_id).await,
                            None => false,
                        };
                    sink(SentMessageFacts {
                        provider_id: analytics_facts.0,
                        model: analytics_facts.1,
                        thinking_level: analytics_facts.2,
                        origin,
                        in_workspace,
                    });
                }
            }
            drop(claim);
            let messages = saved.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
            let stored = messages
                .iter()
                .rev()
                .filter_map(Value::as_object)
                .find(|m| m.get("id").and_then(Value::as_str) == Some(message_id.as_str()))
                .cloned()
                .unwrap_or_else(|| message.as_object().cloned().unwrap_or_default());
            let mut out = Object::new();
            out.insert("turnId", turn_id.into());
            out.insert("streamId", stream_id.into());
            out.insert("status", "accepted".into());
            out.insert("message", Value::Object(project_message(&saved, &stored)));
            Ok(Value::Object(out))
        })
        .await
    }
}

impl aiden_remote_host::revocation::DeviceResource for ChatService {
    fn revoke_device(&self, device_id: &str) {
        self.attachments.revoke_device(device_id);
    }
}

fn str_of(object: &Object, key: &str) -> Option<String> {
    object.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

struct ParsedCreate {
    workspace_id: String,
    provider_id: Option<String>,
    model_id: Option<String>,
    no_workspace: bool,
}

impl ParsedCreate {
    fn canonical(&self) -> Value {
        let mut out = Object::new();
        out.insert("workspaceId", self.workspace_id.as_str().into());
        if let Some(p) = &self.provider_id {
            out.insert("providerId", p.as_str().into());
        }
        if let Some(m) = &self.model_id {
            out.insert("model", m.as_str().into());
        }
        if self.no_workspace {
            out.insert("noWorkspace", true.into());
        }
        Value::Object(out)
    }
}

fn bounded_string(value: Option<&Value>, maximum: usize) -> Option<String> {
    let text = value?.as_str()?;
    (!text.is_empty() && text.chars().count() <= maximum).then(|| text.to_owned())
}

fn has_exact_keys(record: &Object, required: &[&str], optional: &[&str]) -> bool {
    required.iter().all(|k| record.contains_key(k))
        && record.keys().all(|k| required.contains(&k.as_str()) || optional.contains(&k.as_str()))
}

/// `parseMove(input)`: `{ workspaceId, confirmedForeground: true }`.
fn parse_move(input: &Value) -> HostResult<String> {
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The chat move request is invalid.", 400);
    let record = input.as_object().ok_or_else(invalid)?;
    if !has_exact_keys(record, &["workspaceId", "confirmedForeground"], &[])
        || record.get("confirmedForeground") != Some(&Value::Bool(true))
    {
        return Err(invalid());
    }
    let workspace_id = bounded_string(record.get("workspaceId"), 128).ok_or_else(invalid)?;
    safe_id(&workspace_id, "workspace")
}

fn parse_create(input: &Value) -> HostResult<ParsedCreate> {
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The chat creation request is invalid.", 400);
    let record = input.as_object().ok_or_else(invalid)?;
    if !has_exact_keys(record, &["workspaceId"], &["providerId", "modelId", "noWorkspace"]) {
        return Err(invalid());
    }
    let workspace_id = bounded_string(record.get("workspaceId"), 128).ok_or_else(invalid)?;
    let no_workspace = match record.get("noWorkspace") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err(invalid()),
    };
    let optional = |key: &str| -> HostResult<Option<String>> {
        match record.get(key) {
            None => Ok(None),
            some => bounded_string(some, 256).map(Some).ok_or_else(invalid),
        }
    };
    Ok(ParsedCreate {
        workspace_id: safe_id(&workspace_id, "workspace")?,
        provider_id: optional("providerId")?,
        model_id: optional("modelId")?,
        no_workspace,
    })
}

struct ParsedTurn {
    text: String,
    provider_id: Option<String>,
    model_id: Option<String>,
    thinking_level: Option<String>,
    attachment_ids: Option<Value>,
    save_selection: bool,
    skill: Option<aiden_slash::catalog::SkillInvocationV1>,
}

/// A resolved selection (`models.resolve`).
struct Selection {
    provider_id: String,
    model_id: String,
    thinking_levels: Vec<String>,
    supports_images: bool,
}

impl ParsedTurn {
    fn canonical(&self) -> Value {
        let mut out = Object::new();
        out.insert("text", self.text.as_str().into());
        if let Some(p) = &self.provider_id {
            out.insert("providerId", p.as_str().into());
        }
        if let Some(m) = &self.model_id {
            out.insert("modelId", m.as_str().into());
        }
        if let Some(t) = &self.thinking_level {
            out.insert("thinkingLevel", t.as_str().into());
        }
        if let Some(ids) = &self.attachment_ids {
            out.insert("attachmentIds", ids.clone());
        }
        if self.save_selection {
            out.insert("saveSelection", true.into());
        }
        if let Some(skill) = &self.skill {
            out.insert("skill", skill.to_value());
        }
        Value::Object(out)
    }
}

const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

fn parse_turn(input: &Value) -> HostResult<ParsedTurn> {
    let invalid = || {
        HostError::service(
            ErrorCode::InvalidRequest,
            "The turn must contain bounded text or valid attachment references.",
            400,
        )
    };
    let record = input.as_object().ok_or_else(invalid)?;
    if !has_exact_keys(
        record,
        &["text"],
        &["providerId", "modelId", "thinkingLevel", "attachmentIds", "skill", "saveSelection"],
    ) {
        return Err(invalid());
    }
    let attachment_ids = record.get("attachmentIds");
    let ids_ok = attachment_ids.is_none_or(|ids| {
        ids.as_array().is_some_and(|ids| {
            (1..=aiden_remote_host::attachments::MAX_ATTACHMENTS_PER_TURN).contains(&ids.len())
                && ids.iter().all(|id| id.as_str().is_some())
        })
    });
    let text = record.get("text").and_then(Value::as_str).ok_or_else(invalid)?;
    if !ids_ok || text.chars().count() > 200_000 || (text.trim().is_empty() && attachment_ids.is_none()) {
        return Err(invalid());
    }
    if record.get("saveSelection").is_some_and(|v| !matches!(v, Value::Bool(_))) {
        return Err(invalid());
    }
    let skill = match record.get("skill") {
        None => None,
        Some(value) => Some(
            aiden_slash::catalog::parse_skill_invocation_v1(value)
                .map_err(|_| HostError::service(ErrorCode::InvalidRequest, "The skill invocation is invalid.", 400))?,
        ),
    };
    let optional = |key: &str| -> HostResult<Option<String>> {
        match record.get(key) {
            None => Ok(None),
            some => bounded_string(some, 256).map(Some).ok_or_else(invalid),
        }
    };
    let thinking_level = match record.get("thinkingLevel") {
        None => None,
        Some(Value::String(level)) if THINKING_LEVELS.contains(&level.as_str()) => Some(level.as_str().to_owned()),
        Some(_) => return Err(invalid()),
    };
    Ok(ParsedTurn {
        text: text.to_owned(),
        provider_id: optional("providerId")?,
        model_id: optional("modelId")?,
        thinking_level,
        attachment_ids: attachment_ids.cloned(),
        save_selection: record.get("saveSelection") == Some(&Value::Bool(true)),
        skill,
    })
}

/// The assistant message a finished run saves (the app's sink calls this).
pub fn assistant_message(
    id: &str,
    content: &JsString,
    reasoning: Option<&JsString>,
    timeline: Option<&Value>,
    created_at: i64,
) -> Value {
    let mut message = Object::new();
    message.insert("id", id.into());
    message.insert("role", "assistant".into());
    message.insert("content", Value::String(content.clone()));
    if let Some(reasoning) = reasoning.filter(|r| !r.is_empty()) {
        message.insert("reasoning", Value::String(reasoning.clone()));
    }
    if let Some(timeline) = timeline {
        message.insert("timeline", timeline.clone());
    }
    message.insert("createdAt", Value::from(created_at as f64));
    Value::Object(message)
}

/// `ChatForkErrorCode` (`chat-fork-error.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkErrorCode {
    /// Another copy (or the chat's response) is in progress.
    Busy,
    /// The chat is gone.
    NotFound,
    /// The cut message is gone.
    MessageNotFound,
    /// The cut cannot be forked.
    Ineligible,
    /// The copy is too large.
    TooLarge,
    /// Recovering or unprepared.
    Unavailable,
    /// The destination folder is gone too (continue in a new chat).
    FolderMissing,
}

/// Why a fork failed: a `ChatForkError`, or anything else (passed through as it is).
#[derive(Debug, Clone, PartialEq)]
pub enum ForkFailure {
    /// `ChatForkError(code, message)`.
    Fork(ForkErrorCode, String),
    /// Any other failure, including a caller check's own error.
    Host(HostError),
}

impl From<HostError> for ForkFailure {
    fn from(error: HostError) -> Self {
        Self::Host(error)
    }
}

/// `forkRemoteError`: the status and code a paired client acts on.
fn fork_remote_error(code: ForkErrorCode, message: String) -> HostError {
    match code {
        ForkErrorCode::Busy => ServiceError::new(ErrorCode::OperationInProgress, message, 409).retryable().into(),
        ForkErrorCode::NotFound | ForkErrorCode::MessageNotFound => {
            HostError::service(ErrorCode::NotFound, message, 404)
        }
        ForkErrorCode::Ineligible => HostError::service(ErrorCode::InvalidRequest, message, 400),
        ForkErrorCode::TooLarge => HostError::service(ErrorCode::PayloadTooLarge, message, 413),
        ForkErrorCode::Unavailable => HostError::service(ErrorCode::OperationInProgress, message, 409),
        ForkErrorCode::FolderMissing => HostError::service(ErrorCode::WorkspaceUnavailable, message, 409),
    }
}

/// `ChatForkRequest` with a cut (`forkAt`), an optional summary, or Continue in a new chat
/// (`continueIn`, revision 64).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkRequest {
    /// The source chat.
    pub chat_id: String,
    /// The cut message.
    pub message_id: String,
    /// `after` (keep the reply) or `before` (edit the prompt).
    pub position: String,
    /// `summary: { instructions? }`: start the fork with a pending summary.
    pub summary: Option<Option<String>>,
    /// `continueIn: { workspaceId }`: the whole conversation, into another workspace.
    pub continue_in: Option<String>,
}

impl ForkRequest {
    /// A plain cut fork.
    pub fn at(chat_id: impl Into<String>, message_id: impl Into<String>, position: impl Into<String>) -> Self {
        Self {
            chat_id: chat_id.into(),
            message_id: message_id.into(),
            position: position.into(),
            summary: None,
            continue_in: None,
        }
    }
}

/// `ChatForkWorkspaceAdmission`: the source workspace held while it is copied.
pub struct WorkspaceAdmission {
    /// `isAborted()`.
    pub is_aborted: Box<dyn Fn() -> bool + Send + Sync>,
    /// `release()`.
    pub release: Box<dyn FnOnce() + Send>,
}

/// `ChatForkCaller`: the Remote surface's checks around the copy.
pub trait ForkCaller {
    /// `admitWorkspace(workspaceId)`.
    fn admit_workspace(&self, workspace_id: &str) -> WorkspaceAdmission;
    /// `assertSource(source)`: the caller's revision check, before anything is copied.
    fn assert_source(&self, source: &Object) -> HostResult<()>;
    /// `assertInstallable(chat)`: a response that cannot be sent or replayed leaves no chat.
    fn assert_installable(&self, chat: &Object) -> HostResult<()>;
}

/// `ChatForkService`.
pub trait ChatForks: Send + Sync {
    /// `supportsSummaries`.
    fn supports_summaries(&self) -> bool;
    /// `supportsContinue`: the host can continue a chat whose folder is gone.
    fn supports_continue(&self) -> bool {
        false
    }
    /// `fork(request, caller)`.
    fn fork(&self, request: &ForkRequest, caller: &dyn ForkCaller) -> Result<Object, ForkFailure>;
}

/// Why a fork-summary action failed: `ForkSummaryStateError` (the summary moved on) or anything else.
#[derive(Debug, Clone, PartialEq)]
pub enum ForkSummaryFailure {
    /// `ForkSummaryStateError(message)`.
    State(String),
    /// Anything else, passed through.
    Other(HostError),
}

/// The fork-summary actions (`forks.summaries`).
pub trait ForkSummaryActions: Send + Sync {
    /// `retry(chatId)`.
    fn retry(&self, chat_id: &str) -> Result<Object, ForkSummaryFailure>;
    /// `skip(chatId)`.
    fn skip(&self, chat_id: &str) -> Result<Object, ForkSummaryFailure>;
    /// `cancel(chatId)`: false when none was running.
    fn cancel(&self, chat_id: &str) -> bool;
}

/// `options.forks`.
#[derive(Clone)]
pub struct ForkDeps {
    /// The fork service.
    pub service: Arc<dyn ChatForks>,
    /// `admitWorkspace(workspaceId)`.
    pub admit_workspace: Arc<dyn Fn(&str) -> WorkspaceAdmission + Send + Sync>,
    /// Fork-summary actions, when the host summarizes forks.
    pub summaries: Option<Arc<dyn ForkSummaryActions>>,
}

/// `MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS`.
const MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS: usize = 1_000;

struct ParsedFork {
    message_id: String,
    position: String,
    summary: Option<Option<String>>,
    /// `continueIn: { workspaceId }` (revision 64): the whole conversation, into another workspace.
    continue_in: Option<String>,
}

impl ParsedFork {
    fn canonical(&self, revision: &str) -> Value {
        let mut out = Object::new();
        out.insert("revision", revision.into());
        if let Some(workspace_id) = &self.continue_in {
            let mut continue_in = Object::new();
            continue_in.insert("workspaceId", workspace_id.as_str().into());
            out.insert("continueIn", Value::Object(continue_in));
            return Value::Object(out);
        }
        out.insert("messageId", self.message_id.as_str().into());
        out.insert("position", self.position.as_str().into());
        if let Some(summary) = &self.summary {
            let mut body = Object::new();
            if let Some(instructions) = summary {
                body.insert("instructions", instructions.as_str().into());
            }
            out.insert("summary", Value::Object(body));
        }
        Value::Object(out)
    }
}

/// `parseFork(input)`.
fn parse_fork(input: &Value) -> HostResult<ParsedFork> {
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The chat fork request is invalid.", 400);
    let record = input.as_object().ok_or_else(invalid)?;
    if record.contains_key("continueIn") {
        let continue_in = record.get("continueIn").and_then(Value::as_object);
        let valid = record.len() == 1
            && continue_in.is_some_and(|target| {
                target.len() == 1 && bounded_string(target.get("workspaceId"), 128).is_some_and(|id| is_safe_id(&id))
            });
        if !valid {
            return Err(invalid());
        }
        let workspace_id = continue_in
            .and_then(|target| target.get("workspaceId"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        return Ok(ParsedFork {
            message_id: String::new(),
            position: String::new(),
            summary: None,
            continue_in: Some(workspace_id),
        });
    }
    if !has_exact_keys(record, &["messageId", "position"], &["summary"]) {
        return Err(invalid());
    }
    let message_id = bounded_string(record.get("messageId"), 128).filter(|id| is_safe_id(id)).ok_or_else(invalid)?;
    let position = match record.get("position").and_then(Value::as_str) {
        Some(position @ ("after" | "before")) => position.to_owned(),
        _ => return Err(invalid()),
    };
    let summary = match record.get("summary") {
        None => None,
        Some(Value::Object(summary)) => {
            if summary.keys().any(|key| key != "focus") {
                return Err(invalid());
            }
            match summary.get("focus") {
                None => Some(None),
                Some(Value::String(focus)) => {
                    let text = focus.to_string();
                    let trimmed = aiden_shared::js::trim(&text);
                    if trimmed.is_empty() || focus.len() > MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS {
                        return Err(invalid());
                    }
                    Some(Some(trimmed.to_owned()))
                }
                Some(_) => return Err(invalid()),
            }
        }
        Some(_) => return Err(invalid()),
    };
    Ok(ParsedFork { message_id, position, summary, continue_in: None })
}

/// `largestStagedAttachment`: the largest projection staging can return for a stored attachment.
fn largest_staged_attachment(attachment: &Value) -> Value {
    let mut out = Object::new();
    out.insert("id", format!("att_{}", "x".repeat(43)).into());
    for key in ["name", "mimeType", "kind"] {
        out.insert(key, attachment.get(key).cloned().unwrap_or(Value::Null));
    }
    out.insert("size", 9_007_199_254_740_991.0.into());
    out.insert("expiresAt", "+275760-09-13T00:00:00.000Z".into());
    Value::Object(out)
}

struct Prefill {
    text: String,
    stored: Vec<Value>,
}

/// The Remote side of one fork: the revision check, the cut it records, and the install check.
struct RemoteForkCaller<'a> {
    service: &'a ChatService,
    forks: &'a ForkDeps,
    revision: &'a str,
    parsed: &'a ParsedFork,
    cut: Mutex<Option<Object>>,
}

impl RemoteForkCaller<'_> {
    /// A fork before a prompt hands that prompt back to edit and resend.
    fn prefill(&self) -> Option<Prefill> {
        if self.parsed.position != "before" {
            return None;
        }
        let cut = lock(&self.cut).clone()?;
        if cut.get("role").and_then(Value::as_str) != Some("user") {
            return None;
        }
        Some(Prefill {
            text: bounded_scalar_prefix(cut.get("content").and_then(Value::as_str).unwrap_or_default(), 200_000),
            stored: aiden_chats::message_fields::safe_stored_attachments(cut.get("attachments")).unwrap_or_default(),
        })
    }
}

impl ForkCaller for RemoteForkCaller<'_> {
    fn admit_workspace(&self, workspace_id: &str) -> WorkspaceAdmission {
        (self.forks.admit_workspace)(workspace_id)
    }

    fn assert_source(&self, source: &Object) -> HostResult<()> {
        if !revision_matches(self.revision, source) {
            return Err(stale_revision());
        }
        let cut = source
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| {
                messages.iter().find(|m| m.get("id").and_then(Value::as_str) == Some(self.parsed.message_id.as_str()))
            })
            .and_then(Value::as_object)
            .cloned();
        *lock(&self.cut) = cut;
        Ok(())
    }

    fn assert_installable(&self, chat: &Object) -> HostResult<()> {
        let prefill = self.prefill().map(|prefill| {
            let attachments = prefill
                .stored
                .iter()
                .take(aiden_remote_host::attachments::MAX_ATTACHMENTS_PER_TURN)
                .map(largest_staged_attachment)
                .collect();
            (prefill.text, attachments)
        });
        self.service.fork_result(chat, prefill).map(drop)
    }
}

impl ChatService {
    /// Wires chat forks (`options.forks`, `chat-fork-v1`).
    #[must_use]
    pub fn with_forks(mut self, forks: ForkDeps) -> Self {
        self.forks = Some(forks);
        self
    }

    /// Wires the Agent Slider (`deviceSupportsAgentSlider`, `hostHasAgentSlider`).
    #[must_use]
    pub fn with_agent_slider(mut self, slider: AgentSlider) -> Self {
        self.agent_slider = Some(slider);
        self
    }

    /// `supportsAgentSlider`: whether turns from slider devices are fitted and may save a level.
    pub fn supports_agent_slider(&self) -> bool {
        self.agent_slider.is_some()
    }

    /// Wires No workspace chat folders (`options.noWorkspace`, contract revision 51).
    #[must_use]
    pub fn with_no_workspace(mut self, no_workspace: NoWorkspace) -> Self {
        self.no_workspace = Some(no_workspace);
        self
    }

    /// `assigningNoWorkspace(assign)`: serialized only while No workspace folders are in play.
    fn assigning_no_workspace<T>(&self, assign: impl FnOnce() -> T) -> T {
        if self.no_workspace.is_none() {
            return assign();
        }
        let _turn = self.no_workspace_assignments.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        assign()
    }

    /// `move(deviceId, chatId, revision, key, input)`: an empty chat moves to another workspace,
    /// and a hidden No workspace folder it left is released. Bot chats are permanently bound to
    /// their hidden managed home, so this route never reaches them.
    pub async fn move_chat(
        &self,
        device_id: &str,
        chat_id: &str,
        revision: &str,
        key: &str,
        input: &Value,
    ) -> HostResult<Value> {
        if self.classify(chat_id)?.bot_id.is_some() {
            return Err(HostError::service(ErrorCode::NotFound, "This Aiden chat no longer exists.", 404));
        }
        let workspace_id = parse_move(input)?;
        let resource = safe_id(chat_id, "chat")?;
        let mut canonical = Object::new();
        canonical.insert("revision", revision.into());
        canonical.insert("workspaceId", workspace_id.as_str().into());
        canonical.insert("confirmedForeground", true.into());
        let scope = OperationScope::new(device_id, "POST /chats/{id}/move", &resource, key);
        self.execute(scope, Value::Object(canonical), async {
            // The release runs inside the same turn, so no other assignment can claim the folder
            // between the emptiness check and its removal.
            let moved = self
                .assigning_no_workspace(|| {
                    let previous = self
                        .deps
                        .store
                        .list_all()?
                        .into_iter()
                        .find(|entry| entry.get("id").and_then(Value::as_str) == Some(resource.as_str()));
                    let moved = self.deps.store.move_empty(&resource, &workspace_id, revision)?;
                    let left = previous
                        .map(|chat| chat.get("workspaceId").and_then(Value::as_str).unwrap_or("default").to_owned());
                    // Best effort: the move is already saved, so a failed release must not turn
                    // it into an error (startup clears hidden folders left without a chat).
                    if let (Some(left), Some(no_workspace)) = (left, &self.no_workspace)
                        && left != workspace_id
                    {
                        (no_workspace.release)(&left).ok();
                    }
                    Ok(moved)
                })
                .map_err(ActionError::Failed)?;
            project_chat_with(&moved, self.title_pending(&resource)).map_err(ActionError::Failed)
        })
        .await
    }

    /// Whether this host can fork chats (`chat-fork-v1`).
    pub fn supports_forks(&self) -> bool {
        self.forks.is_some()
    }

    /// Whether this host can fork with a summary (`chat-fork-summary-v1`).
    pub fn supports_fork_summaries(&self) -> bool {
        self.forks.as_ref().is_some_and(|forks| forks.service.supports_summaries() && forks.summaries.is_some())
    }

    /// The fork response, refused when it is too large to send or to replay.
    fn fork_result(&self, chat: &Object, prefill: Option<(String, Vec<Value>)>) -> HostResult<Value> {
        let id = chat.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let mut out = Object::new();
        out.insert("chat", project_chat_with(chat, self.title_pending(&id))?);
        if let Some((text, attachments)) = prefill {
            let mut body = Object::new();
            body.insert("text", text.into());
            if !attachments.is_empty() {
                body.insert("attachments", Value::Array(attachments));
            }
            out.insert("prefill", Value::Object(body));
        }
        let result = Value::Object(out);
        let too_large = || {
            HostError::service(
                ErrorCode::PayloadTooLarge,
                "This chat is too large to fork from a paired device. Fork it on your computer.",
                413,
            )
        };
        if aiden_json::to_string(&result).len() > aiden_remote_proto::MAX_JSON_RESPONSE_BYTES {
            return Err(too_large());
        }
        aiden_remote_host::operations::assert_durable_result(&result).map_err(|_| too_large())?;
        Ok(result)
    }

    /// The attachments with each stored image's bytes read back from its file, for restaging.
    fn with_image_bytes(&self, attachments: Vec<Value>) -> Vec<Value> {
        attachments
            .into_iter()
            .map(|attachment| {
                let Some(record) = attachment.as_object() else { return attachment };
                if record.get("kind").and_then(Value::as_str) != Some("image") || record.contains_key("data") {
                    return attachment;
                }
                let sha256 = record.get("sha256").and_then(Value::as_str).unwrap_or_default();
                let size = record.get("size").and_then(Value::as_f64).unwrap_or(0.0);
                match self.deps.store.read_image(sha256, size as u64) {
                    Ok(Some(bytes)) => {
                        let mut with = record.clone();
                        with.insert("data", base64::engine::general_purpose::STANDARD.encode(bytes).into());
                        Value::Object(with)
                    }
                    _ => attachment,
                }
            })
            .collect()
    }

    /// `fork(deviceId, chatId, revision, key, input)`: `after` keeps the chosen settled reply;
    /// `before` keeps everything before the chosen prompt and returns that prompt as `prefill`
    /// with its attachments restaged for this device.
    pub async fn fork(
        &self,
        device_id: &str,
        chat_id: &str,
        revision: &str,
        key: &str,
        input: &Value,
    ) -> HostResult<Value> {
        let Some(forks) = self.forks.clone() else {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        if self.classify(chat_id)?.bot_id.is_some() {
            return Err(not_found_chat());
        }
        let parsed = parse_fork(input)?;
        if parsed.continue_in.is_some() {
            if !forks.service.supports_continue() {
                return Err(HostError::service(
                    ErrorCode::NotFound,
                    "Continuing in a new chat is unavailable on this host.",
                    404,
                ));
            }
            let allowed = flag(self.continue_in_new_chat.as_ref(), device_id).await;
            if !allowed {
                return Err(HostError::service(
                    ErrorCode::CapabilityDenied,
                    "This device does not have access to that Aiden capability.",
                    403,
                ));
            }
        }
        if parsed.summary.is_some() && !self.supports_fork_summaries() {
            return Err(HostError::service(
                ErrorCode::NotFound,
                "Fork with summary is not available on this computer.",
                404,
            ));
        }
        let resource = safe_id(chat_id, "chat")?;
        let scope = OperationScope::new(device_id, "POST /chats/{id}/fork", &resource, key);
        let canonical = parsed.canonical(revision);
        self.execute(scope, canonical, async {
            let caller =
                RemoteForkCaller { service: self, forks: &forks, revision, parsed: &parsed, cut: Mutex::default() };
            let request = ForkRequest {
                chat_id: resource.clone(),
                message_id: parsed.message_id.clone(),
                position: parsed.position.clone(),
                summary: parsed.summary.clone(),
                continue_in: parsed.continue_in.clone(),
            };
            let forked = forks.service.fork(&request, &caller).map_err(|failure| {
                ActionError::Failed(match failure {
                    ForkFailure::Fork(code, message) => fork_remote_error(code, message),
                    ForkFailure::Host(error) => error,
                })
            })?;
            let forked_id = forked.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let prefill = caller.prefill();
            let prefill = match prefill {
                None => None,
                Some(Prefill { text, stored }) => {
                    let staged = if stored.is_empty() {
                        Vec::new()
                    } else {
                        let restaged = self.with_image_bytes(stored);
                        self.attachments.stage(device_id, &forked_id, &restaged).map_err(ActionError::Failed)?.staged
                    };
                    Some((text, staged))
                }
            };
            self.fork_result(&forked, prefill).map_err(ActionError::Failed)
        })
        .await
    }

    /// Checks the chat is a fork with a summary, on a host that summarizes forks.
    fn fork_summaries(&self, chat_id: &str) -> HostResult<Arc<dyn ForkSummaryActions>> {
        let summaries = self
            .forks
            .as_ref()
            .and_then(|forks| forks.summaries.clone())
            .filter(|_| self.supports_fork_summaries())
            .ok_or_else(|| HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404))?;
        let chat = self.chat(chat_id)?;
        let has_summary = chat.get("forkedFrom").and_then(|lineage| lineage.get("summary")).is_some();
        if chat.contains_key("botId") || !has_summary {
            return Err(HostError::service(ErrorCode::NotFound, "This chat has no fork summary.", 404));
        }
        Ok(summaries)
    }

    fn settle_fork_summary(&self, result: Result<Object, ForkSummaryFailure>) -> HostResult<Value> {
        match result {
            Ok(chat) => {
                let id = chat.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                project_chat_with(&chat, self.title_pending(&id))
            }
            // The summary moved on (finished, retried or cancelled elsewhere).
            Err(ForkSummaryFailure::State(message)) => {
                Err(HostError::service(ErrorCode::RevisionConflict, message, 409))
            }
            Err(ForkSummaryFailure::Other(error)) => Err(error),
        }
    }

    /// `retryForkSummary(chatId)`: try a failed fork summary again with the same focus.
    pub fn retry_fork_summary(&self, chat_id: &str) -> HostResult<Value> {
        let summaries = self.fork_summaries(chat_id)?;
        self.settle_fork_summary(summaries.retry(chat_id))
    }

    /// `skipForkSummary(chatId)`: the fork becomes a plain fork.
    pub fn skip_fork_summary(&self, chat_id: &str) -> HostResult<Value> {
        let summaries = self.fork_summaries(chat_id)?;
        self.settle_fork_summary(summaries.skip(chat_id))
    }

    /// `cancelForkSummary(chatId)`: `{ cancelled }`, false when none was running.
    pub fn cancel_fork_summary(&self, chat_id: &str) -> HostResult<Value> {
        let summaries = self.fork_summaries(chat_id)?;
        let mut out = Object::new();
        out.insert("cancelled", summaries.cancel(chat_id).into());
        Ok(Value::Object(out))
    }
}

/// `startSummary(chatId)`: begin summarizing a fork whose summary is pending.
pub type StartForkSummary = Arc<dyn Fn(&str) + Send + Sync>;

/// `createChatForkService` over the chat store ([`aiden_chats::fork::ChatForkService`]): copies the
/// source's visible history through the cut into a new chat in the same workspace. One copy runs
/// at a time; a chat with a live turn is not copied; a copy the caller refuses is never installed.
pub struct StoreForks {
    store: Arc<aiden_chats::store::ChatStore>,
    begin_copy: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    workspace_exists: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// `journal`: the fork carries the source's model-side journal through the cut, so its first
    /// turn reuses the frozen chat head and the prompt cache (desktop TS
    /// `chat-fork-service-main.ts`; `aiden serve` seeds from visible history instead).
    journal: Option<Arc<dyn aiden_chats::fork::ChatForkJournal + Send + Sync>>,
    start_summary: Option<StartForkSummary>,
    /// `workspaceFolderMissing`: `Some` when this host can continue a chat whose folder is gone
    /// (revision 64).
    continue_folder_missing: Option<WorkspaceFolderMissing>,
    active: std::sync::atomic::AtomicBool,
}

impl StoreForks {
    /// A fork service over `store`. `begin_copy(chatId)` is false while the chat has a live
    /// response or approval; `workspace_exists` checks the source's workspace is still there.
    pub fn new(
        store: Arc<aiden_chats::store::ChatStore>,
        begin_copy: Arc<dyn Fn(&str) -> bool + Send + Sync>,
        workspace_exists: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    ) -> Self {
        Self {
            store,
            begin_copy,
            workspace_exists,
            journal: None,
            start_summary: None,
            continue_folder_missing: None,
            active: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// `workspaceFolderMissing`: wires Continue in a new chat (revision 64), which this host then
    /// offers for a chat whose own folder is gone.
    #[must_use]
    pub fn with_continue(mut self, workspace_folder_missing: Arc<dyn Fn(&str) -> bool + Send + Sync>) -> Self {
        self.continue_folder_missing = Some(workspace_folder_missing);
        self
    }

    /// `journal`: the fork keeps the source's Pi journal (tool results, compaction checkpoints and
    /// the frozen chat head) through the cut. Without one it rebuilds from visible history.
    #[must_use]
    pub fn with_journal(mut self, journal: Arc<dyn aiden_chats::fork::ChatForkJournal + Send + Sync>) -> Self {
        self.journal = Some(journal);
        self
    }

    /// `startSummary(chatId)`: the host summarizes forks, so Fork with summary is offered.
    #[must_use]
    pub fn with_summaries(mut self, start_summary: StartForkSummary) -> Self {
        self.start_summary = Some(start_summary);
        self
    }

    fn fork_inner(&self, request: &ForkRequest, caller: &dyn ForkCaller) -> Result<Object, ForkFailure> {
        let caller = StoreForkCaller { caller, host_error: Mutex::new(None) };
        let service = aiden_chats::fork::ChatForkService::new(self);
        let fork_request = aiden_chats::fork::ChatForkRequest {
            chat_id: &request.chat_id,
            fork_at: (request.continue_in.is_none())
                .then_some((request.message_id.as_str(), request.position.as_str())),
            summary: request
                .summary
                .as_ref()
                .map(|instructions| aiden_chats::fork::ForkSummaryRequest { instructions: instructions.as_deref() }),
            continue_in: request.continue_in.as_deref(),
        };
        let result = service.fork(&fork_request, &caller);
        // A caller check's own error passes through unchanged.
        if let Some(error) = lock_or_recover(&caller.host_error).take() {
            return Err(ForkFailure::Host(error));
        }
        result.map_err(|error| {
            let code = match error.code {
                aiden_chats::fork::ChatForkErrorCode::Busy => ForkErrorCode::Busy,
                aiden_chats::fork::ChatForkErrorCode::NotFound => ForkErrorCode::NotFound,
                aiden_chats::fork::ChatForkErrorCode::MessageNotFound => ForkErrorCode::MessageNotFound,
                aiden_chats::fork::ChatForkErrorCode::Ineligible => ForkErrorCode::Ineligible,
                aiden_chats::fork::ChatForkErrorCode::TooLarge => ForkErrorCode::TooLarge,
                aiden_chats::fork::ChatForkErrorCode::Unavailable => ForkErrorCode::Unavailable,
                aiden_chats::fork::ChatForkErrorCode::FolderMissing => ForkErrorCode::FolderMissing,
            };
            ForkFailure::Fork(code, error.to_string())
        })
    }
}

fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl aiden_chats::fork::ChatForkDeps for StoreForks {
    fn store(&self) -> &aiden_chats::store::ChatStore {
        &self.store
    }

    fn begin_chat_copy(&self, chat_id: &str) -> Option<Box<dyn Fn() + '_>> {
        (self.begin_copy)(chat_id).then(|| Box::new(|| {}) as Box<dyn Fn()>)
    }

    fn workspace_exists(&self, workspace_id: &str) -> Result<bool, aiden_chats::fork::ChatForkError> {
        Ok((self.workspace_exists)(workspace_id))
    }

    fn supports_summaries(&self) -> bool {
        self.start_summary.is_some()
    }

    fn supports_continue(&self) -> bool {
        self.continue_folder_missing.is_some()
    }

    fn workspace_folder_missing(&self, workspace_id: &str) -> Option<bool> {
        self.continue_folder_missing.as_ref().map(|missing| missing(workspace_id))
    }

    fn start_summary(&self, chat_id: &str) {
        if let Some(start) = &self.start_summary {
            start(chat_id);
        }
    }

    fn journal(&self) -> Option<&dyn aiden_chats::fork::ChatForkJournal> {
        self.journal.as_ref().map(|journal| journal.as_ref() as &dyn aiden_chats::fork::ChatForkJournal)
    }
}

/// The Remote caller as an [`aiden_chats::fork::ChatForkCaller`]; its own refusals keep their
/// [`HostError`] in `host_error`.
struct StoreForkCaller<'a> {
    caller: &'a dyn ForkCaller,
    host_error: Mutex<Option<HostError>>,
}

impl StoreForkCaller<'_> {
    fn refuse(&self, error: HostError) -> aiden_chats::fork::ChatForkError {
        let message = error.to_string();
        *lock_or_recover(&self.host_error) = Some(error);
        aiden_chats::fork::ChatForkError::new(aiden_chats::fork::ChatForkErrorCode::Unavailable, message)
    }
}

struct StoreForkHold(Mutex<Option<WorkspaceAdmission>>);

impl aiden_chats::fork::WorkspaceHold for StoreForkHold {
    fn is_aborted(&self) -> bool {
        lock_or_recover(&self.0).as_ref().is_some_and(|admission| (admission.is_aborted)())
    }

    fn release(&self) {
        if let Some(admission) = lock_or_recover(&self.0).take() {
            (admission.release)();
        }
    }
}

impl aiden_chats::fork::ChatForkCaller for StoreForkCaller<'_> {
    fn admit_workspace(
        &self,
        workspace_id: &str,
    ) -> Result<Box<dyn aiden_chats::fork::WorkspaceHold + '_>, aiden_chats::fork::ChatForkError> {
        Ok(Box::new(StoreForkHold(Mutex::new(Some(self.caller.admit_workspace(workspace_id))))))
    }

    fn assert_source(&self, source: &Object) -> Result<(), aiden_chats::fork::ChatForkError> {
        self.caller.assert_source(source).map_err(|error| self.refuse(error))
    }

    fn assert_installable(&self, chat: &Object) -> Result<(), aiden_chats::fork::ChatForkError> {
        self.caller.assert_installable(chat).map_err(|error| self.refuse(error))
    }
}

impl ChatForks for StoreForks {
    fn supports_summaries(&self) -> bool {
        self.start_summary.is_some()
    }

    fn supports_continue(&self) -> bool {
        self.continue_folder_missing.is_some()
    }

    fn fork(&self, request: &ForkRequest, caller: &dyn ForkCaller) -> Result<Object, ForkFailure> {
        use std::sync::atomic::Ordering;
        if self.active.swap(true, Ordering::SeqCst) {
            return Err(ForkFailure::Fork(ForkErrorCode::Busy, "Another chat copy is already in progress.".to_owned()));
        }
        let result = self.fork_inner(request, caller);
        self.active.store(false, Ordering::SeqCst);
        result
    }
}

/// A skill catalog lookup: the registry's renderer-safe projection for a workspace.
pub type SkillCatalogLookup =
    Arc<dyn Fn(&str) -> BoxFut<'static, Result<Vec<SkillCatalogEntry>, SkillInvocationError>> + Send + Sync>;
/// `botSkillCatalog(deviceId, botId, chatId, workspaceId)`.
pub type BotSkillCatalogLookup = Arc<
    dyn Fn(&str, &str, &str, &str) -> BoxFut<'static, Result<Vec<SkillCatalogEntry>, SkillInvocationError>>
        + Send
        + Sync,
>;
/// `deviceSupportsSkillInvocation(deviceId)`: the device negotiated `skills:invoke`.
pub type SkillGrantLookup = Arc<dyn Fn(&str) -> BoxFut<'static, bool> + Send + Sync>;

/// Chat skills (`chat-skills-v1`, `skills:invoke`): the catalog, the fresh resolver behind the
/// desktop lease and the device grant lookup. A host lists and runs skills only with all three.
#[derive(Clone)]
pub struct ChatSkills {
    /// `deviceSupportsSkillInvocation`.
    pub device_supports: Option<SkillGrantLookup>,
    /// `skillCatalog(workspaceId)`.
    pub catalog: Option<SkillCatalogLookup>,
    /// `botSkillCatalog`: Bot chats see only what their authority allows (none when unwired).
    pub bot_catalog: Option<BotSkillCatalogLookup>,
    /// `resolveSkillInvocation`: fresh lease redemption for a turn's `skill` field.
    pub resolve: Option<Arc<dyn aiden_skills::ResolveFreshSkill>>,
    /// `workspaceMutationGate`: a skill turn holds an admission while it prepares.
    pub gate: Arc<aiden_skills::WorkspaceMutationGate>,
}

impl Default for ChatSkills {
    fn default() -> Self {
        Self {
            device_supports: None,
            catalog: None,
            bot_catalog: None,
            resolve: None,
            gate: aiden_skills::workspace_mutation_gate(),
        }
    }
}

/// `skillInvocationRemoteError`: skill-lease failures onto the remote error vocabulary.
pub fn skill_invocation_remote_error(error: &SkillInvocationError) -> HostError {
    match error.code {
        SkillInvocationErrorCode::InstructionsTooLarge => {
            HostError::service(ErrorCode::PayloadTooLarge, error.message.as_str(), 413)
        }
        SkillInvocationErrorCode::TurnUnavailable => {
            ServiceError::new(ErrorCode::RateLimited, error.message.as_str(), 429).retryable().into()
        }
        SkillInvocationErrorCode::InvalidReference => {
            HostError::service(ErrorCode::InvalidRequest, error.message.as_str(), 400)
        }
        SkillInvocationErrorCode::SkillUnavailable
        | SkillInvocationErrorCode::SkillChanged
        | SkillInvocationErrorCode::WorkspaceChanged => {
            HostError::service(ErrorCode::SkillUnavailable, error.message.as_str(), 409)
        }
    }
}

/// `AIDEN_REMOTE_SKILL_*` bounds of `parseAidenRemoteSkillCatalogEntry`.
const REMOTE_SKILL_MAX_ENTRIES: usize = 500;
const REMOTE_SKILL_INVOCATION_ID_MAX: usize = 64;
const REMOTE_SKILL_NAME_MAX: usize = 80;
const REMOTE_SKILL_DESCRIPTION_MAX: usize = 240;
const REMOTE_SKILL_UNAVAILABLE_REASON_MAX: usize = 160;

/// `parseAidenRemoteSkillCatalog`: the exact wire contract at the boundary.
fn remote_skill_catalog(skills: &[SkillCatalogEntry]) -> HostResult<Value> {
    let broken = || HostError::msg("Skill catalog is invalid.");
    if skills.len() > REMOTE_SKILL_MAX_ENTRIES {
        return Err(broken());
    }
    let bounded = |value: &str, maximum: usize, allow_empty: bool| {
        (allow_empty || !value.is_empty()) && value.chars().count() <= maximum
    };
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(skills.len());
    for entry in skills {
        let reason_ok = match (&entry.unavailable_reason, entry.available) {
            (None, true) => true,
            (Some(reason), false) => bounded(reason, REMOTE_SKILL_UNAVAILABLE_REASON_MAX, false),
            _ => false,
        };
        if !bounded(&entry.invocation_id, REMOTE_SKILL_INVOCATION_ID_MAX, false)
            || !bounded(&entry.name, REMOTE_SKILL_NAME_MAX, false)
            || !bounded(&entry.description, REMOTE_SKILL_DESCRIPTION_MAX, true)
            || !reason_ok
            || !seen.insert(entry.invocation_id.as_str())
        {
            return Err(broken());
        }
        out.push(entry.to_json());
    }
    let mut catalog = Object::new();
    catalog.insert("skills", Value::Array(out));
    Ok(Value::Object(catalog))
}

impl ChatService {
    /// Wires chat skills (`skillCatalog`, `botSkillCatalog`, `resolveSkillInvocation`,
    /// `deviceSupportsSkillInvocation`).
    #[must_use]
    pub fn with_skills(mut self, skills: ChatSkills) -> Self {
        self.skills = Some(skills);
        self
    }

    /// Wires `options.contextPressure` (`chat-context-pressure-v1`).
    #[must_use]
    pub fn with_context_pressure(mut self, source: ContextPressureSource) -> Self {
        self.context_pressure = Some(source);
        self
    }

    /// Wires `deviceSupportsContinueInNewChat` (revision 64).
    #[must_use]
    pub fn with_continue_in_new_chat(mut self, device_supports: SkillGrantLookup) -> Self {
        self.continue_in_new_chat = Some(device_supports);
        self
    }

    /// Wires `inlineVisuals`: the Mac's Appearance setting a phone's turn draws with.
    #[must_use]
    pub fn with_inline_visuals(mut self, inline_visuals: InlineVisualsLookup) -> Self {
        self.inline_visuals = Some(inline_visuals);
        self
    }

    /// Wires `chat_message_sent`: an outside MCP app's messages are never counted, a paired
    /// Mac's are `peer`, a Bot chat's are `bot`, and only a real workspace folder is `in_workspace`.
    #[must_use]
    pub fn with_analytics(mut self, analytics: ChatAnalytics) -> Self {
        self.analytics = analytics;
        self
    }

    /// `supportsContinueInNewChat`: the fork service can continue a chat whose folder is gone.
    pub fn supports_continue_in_new_chat(&self) -> bool {
        self.forks.as_ref().is_some_and(|forks| forks.service.supports_continue())
    }

    /// Wires `options.newWorktrees` (`chat:new-worktree`).
    #[must_use]
    pub fn with_new_worktrees(mut self, new_worktrees: NewWorktrees) -> Self {
        self.new_worktrees = Some(new_worktrees);
        self
    }

    /// Wires `options.workspaceFolderRefusal`: a turn in a chat whose folder is gone is refused
    /// before it is stored (revision 64).
    #[must_use]
    pub fn with_workspace_folder_refusal(mut self, port: WorkspaceFolderRefusalPort) -> Self {
        self.workspace_folder_refusal = Some(port);
        self
    }

    /// `supportsNewWorktrees`: this host makes worktrees for phones' first messages.
    pub fn supports_new_worktrees(&self) -> bool {
        self.new_worktrees.is_some()
    }

    /// `moveToNewWorktree(deviceId, chatId, revision, key, input)`: put an empty chat in a new
    /// managed worktree made from its workspace, named from the message about to be sent. The
    /// worktree is keyed by the chat, so a retry never makes a second one; an empty chat already
    /// in the worktree made for it answers with that worktree whatever revision or key the retry
    /// carries. A chat that already has messages stays where it is.
    pub async fn move_to_new_worktree(
        &self,
        device_id: &str,
        chat_id: &str,
        revision: &str,
        key: &str,
        input: &Value,
    ) -> HostResult<Value> {
        let Some(new_worktrees) = self.new_worktrees.clone() else {
            return Err(crate::http::endpoint_unavailable());
        };
        if self.classify(chat_id)?.bot_id.is_some() {
            return Err(not_found_chat());
        }
        let text = parse_new_worktree(input)?;
        let resource = safe_id(chat_id, "chat")?;
        let mut canonical = Object::new();
        canonical.insert("text", text.as_str().into());
        let scope = OperationScope::new(device_id, "POST /chats/{id}/worktree", &resource, key);
        self.execute(scope, Value::Object(canonical), async {
            let chat = self.chat(&resource).map_err(ActionError::Failed)?;
            let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
            let workspace =
                chat.get("workspaceId").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned);
            if messages.is_empty()
                && let Some(workspace_id) = &workspace
                && let Some(branch) = (new_worktrees.worktree_branch)(&resource, workspace_id).await
            {
                return new_worktree_result(self, &chat, branch).map_err(ActionError::Failed);
            }
            // Messages first: appending one changes the revision, and a chat that has them must
            // answer operation_stale, not a revision conflict.
            if !messages.is_empty() {
                return Err(ActionError::Failed(chat_has_messages()));
            }
            if !revision_matches(revision, &chat) {
                return Err(ActionError::Failed(stale_revision()));
            }
            let Some(source_workspace_id) = workspace else {
                return Err(ActionError::Failed(HostError::service(
                    ErrorCode::WorkspaceUnavailable,
                    "This chat has no workspace to make a worktree from.",
                    409,
                )));
            };
            let created = match (new_worktrees.create)(device_id, &source_workspace_id, &text, &resource).await {
                Ok(created) => created,
                // A caller's own ServiceError (the request or workspace is unavailable) passes through.
                Err(HostError::Service(error)) => return Err(ActionError::Failed(HostError::Service(error))),
                Err(HostError::Message(_)) => {
                    return Err(ActionError::Failed(HostError::service(
                        ErrorCode::GitCapabilityDenied,
                        "Aiden couldn't make the worktree on your computer. Try again, or send without New worktree.",
                        409,
                    )));
                }
            };
            match self.deps.store.move_empty(&resource, &created.workspace_id, revision) {
                Ok(moved) => new_worktree_result(self, &moved, created.branch).map_err(ActionError::Failed),
                Err(error) => {
                    let current = self.deps.store.get(&resource).ok().flatten();
                    // The chat stayed out of the worktree made for it: take it away again.
                    let in_worktree = current.as_ref().and_then(|chat| chat.get("workspaceId")).and_then(Value::as_str)
                        == Some(created.workspace_id.as_str());
                    if !in_worktree && let Some(discard) = &new_worktrees.discard {
                        (discard)(&created.workspace_id).await.ok();
                    }
                    if let Some(current) = current {
                        if current
                            .get("messages")
                            .and_then(Value::as_array)
                            .is_some_and(|messages| !messages.is_empty())
                        {
                            return Err(ActionError::Failed(chat_has_messages()));
                        }
                        if !revision_matches(revision, &current) {
                            return Err(ActionError::Failed(stale_revision()));
                        }
                    }
                    Err(ActionError::Failed(match error.as_service_error().code {
                        ErrorCode::RevisionConflict => stale_revision(),
                        _ => ServiceError::new(
                            ErrorCode::OperationInProgress,
                            "The chat is busy. Try again in a moment.",
                            409,
                        )
                        .retryable()
                        .into(),
                    }))
                }
            }
        })
        .await
    }

    /// Whether this host projects context pressure (`chat-context-pressure-v1`).
    pub fn supports_context_pressure(&self) -> bool {
        self.context_pressure.is_some()
    }

    /// `contextPressure(chatId, selection)`: the host's own projection reduced to the wire
    /// allowlist. A projection the allowlist cannot describe is dropped, as the desktop meter
    /// drops it. Bot chats are not projected (`not_found`), like forks.
    pub async fn context_pressure(&self, chat_id: &str, selection: Option<(&str, &str)>) -> HostResult<Value> {
        let Some(source) = self.context_pressure.clone() else {
            return Err(crate::http::endpoint_unavailable());
        };
        let chat = self.chat(chat_id)?;
        if chat.get("botId").and_then(Value::as_str).is_some() {
            return Err(not_found_chat());
        }
        let priced = match selection {
            Some((provider_id, model_id)) => {
                let pinned_gemini = str_of(&chat, "providerId").as_deref() == Some("google")
                    && str_of(&chat, "providerId").as_deref() == Some(provider_id)
                    && str_of(&chat, "model").as_deref() == Some(model_id);
                Some(self.resolve_configured(provider_id, model_id, pinned_gemini)?)
            }
            None => None,
        };
        let projected = (source.project)(chat_id, priced)
            .await
            .and_then(|pressure| aiden_remote_proto::dto::project_context_pressure(&pressure).ok());
        Ok(aiden_remote_proto::dto::ChatContextPressure { chat_id: chat_id.to_owned(), pressure: projected }.to_value())
    }

    /// Wires `deviceSupportsQuestionPrompts`. Without it every non-chat-audience turn refuses
    /// `ask_user_question` (TS: a missing lookup is not `true`).
    #[must_use]
    pub fn with_question_prompts(mut self, device_supports: SkillGrantLookup) -> Self {
        self.question_prompts = Some(device_supports);
        self
    }

    /// Wires `deviceIsOutsideApp`: an outside MCP app's turns exclude `child_chats`.
    #[must_use]
    pub fn with_device_is_outside_app(mut self, lookup: AsyncFlagLookup) -> Self {
        self.device_is_outside_app = Some(lookup);
        self
    }

    /// `supportsSkills`: the catalog, the resolver and the grant lookup are all wired. Listing
    /// without running would offer skills a turn refuses.
    pub fn supports_skills(&self) -> bool {
        self.skills.as_ref().is_some_and(|skills| {
            skills.catalog.is_some() && skills.resolve.is_some() && skills.device_supports.is_some()
        })
    }

    async fn device_supports_skill_invocation(&self, device_id: &str) -> bool {
        match self.skills.as_ref().and_then(|skills| skills.device_supports.clone()) {
            Some(lookup) => lookup(device_id).await,
            None => false,
        }
    }

    /// `chatSkillCatalog(deviceId, chatId, acceptsBuiltin)`: the bounded invocable-skill catalog
    /// for one chat. Regular chats see the workspace projection the desktop palette consumes; Bot
    /// chats see only what their authority allows; chats without a real workspace list none.
    pub async fn chat_skill_catalog(&self, device_id: &str, chat_id: &str, accepts_builtin: bool) -> HostResult<Value> {
        let Some((skills, catalog)) =
            self.skills.as_ref().and_then(|skills| skills.catalog.clone().map(|catalog| (skills, catalog)))
        else {
            return Err(crate::http::endpoint_unavailable());
        };
        let chat = self.chat(chat_id)?;
        let workspace_id = aiden_generation_core::thinking_reconcile::persisted_chat_workspace_id(
            chat.get("workspaceId").and_then(Value::as_str),
        )
        .to_owned();
        if workspace_id == ASSISTANT_WORKSPACE_ID {
            return remote_skill_catalog(&[]);
        }
        let listed = match chat.get("botId").and_then(Value::as_str) {
            Some(bot_id) => match &skills.bot_catalog {
                Some(bot_catalog) => bot_catalog(device_id, bot_id, chat_id, &workspace_id).await,
                None => Ok(Vec::new()),
            },
            None => catalog(&workspace_id).await,
        };
        let listed = listed.map_err(|error| skill_invocation_remote_error(&error))?;
        let listed: Vec<SkillCatalogEntry> = listed
            .into_iter()
            .filter(|entry| accepts_builtin || entry.source != aiden_skills::SkillSource::Builtin)
            .collect();
        remote_skill_catalog(&listed)
    }

    /// The skill half of a turn: admission on the chat's workspace, fresh resolution through the
    /// lease, and the formatted prompt. A mutation that began while it prepared refuses the turn.
    async fn prepare_skill_turn(
        &self,
        chat: &Object,
        skill: &aiden_slash::catalog::SkillInvocationV1,
        text: &str,
        attachments: &[Object],
        message_id: &str,
    ) -> HostResult<aiden_skills::invocation::PreparedInvocation> {
        let Some((gate, resolve)) =
            self.skills.as_ref().and_then(|skills| skills.resolve.clone().map(|resolve| (&skills.gate, resolve)))
        else {
            return Err(crate::http::endpoint_unavailable());
        };
        let workspace_id =
            aiden_skills::require_skill_invocation_workspace(chat.get("workspaceId").and_then(Value::as_str))
                .map_err(|error| skill_invocation_remote_error(&error))?;
        let admission = gate.admit(&workspace_id).map_err(|refusal| -> HostError {
            ServiceError::new(ErrorCode::RateLimited, refusal.0, 429).retryable().into()
        })?;
        let attachments: Vec<aiden_protocol::Attachment> = attachments
            .iter()
            .filter_map(|attachment| aiden_json::from_value_ref(&Value::Object(attachment.clone())).ok())
            .collect();
        let input = aiden_skills::PrepareSkillInvocationForAppendInput {
            invocation_id: &skill.invocation_id,
            role: aiden_protocol::ChatRole::User,
            content: text,
            attachments: (!attachments.is_empty()).then_some(attachments.as_slice()),
            grabbed_elements: None,
            workspace_id: &workspace_id,
            user_message_id: message_id,
        };
        let prepared = aiden_skills::prepare_skill_invocation_for_append(&input, resolve.as_ref())
            .await
            .map_err(|error| skill_invocation_remote_error(&error))?;
        // The admission's abort releases the turn: the append below must not cross a workspace
        // change that began while the skill was resolving.
        if admission.aborted() {
            return Err(skill_invocation_remote_error(&SkillInvocationError::new(
                SkillInvocationErrorCode::TurnUnavailable,
                "This skill turn is no longer available.",
            )));
        }
        drop(admission);
        Ok(prepared)
    }
}

/// `ASSISTANT_WORKSPACE_ID` (`renderer/shared/chat-workspace.ts`).
const ASSISTANT_WORKSPACE_ID: &str = "assistant";
