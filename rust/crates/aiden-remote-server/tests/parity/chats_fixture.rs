//! Shared fixtures for the v0.2 chat-service tests: a real `aiden-chats` store, a recording
//! turn runner and the model catalog, over a temporary profile.

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code, reason = "test helpers fail loudly")]

//! The chat service's v0.2 surface over a real `aiden-chats` store: idempotent create, rename and
//! delete with exact revisions, turn admission and replay, attachment content, read markers and
//! summary cursors. Pure projections live in `aiden-remote-host`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreOptions};
use aiden_json::{Value, json};
use aiden_remote_crypto::{CryptoError, RandomSource};
use aiden_remote_host::attachments::AttachmentStore;
use aiden_remote_host::chats::RunTimes;
use aiden_remote_host::ports::ModelsPort;
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::chats::{
    ChatBackend, ChatBots, ChatService, ChatServiceDeps, SummaryMarkers, SummarySources, TurnRefusal, TurnRunner,
    TurnStart,
};

pub const ONE_PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const ONE_PIXEL_GIF: &str = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";

pub struct CountingRandom(pub AtomicU64);

impl RandomSource for CountingRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        let seed = self.0.fetch_add(1, Ordering::SeqCst);
        for (index, byte) in buf.iter_mut().enumerate() {
            *byte = (seed as u8).wrapping_mul(31).wrapping_add(index as u8);
        }
        Ok(())
    }
}

pub struct Catalog;

impl ModelsPort for Catalog {
    fn list(&self) -> HostResult<Value> {
        Ok(json!({
            "providers": [{
                "id": "provider-1",
                "models": [{"id": "model-1", "thinkingLevels": ["low", "high"], "supportsImages": true}],
            }],
            "defaults": {"providerId": "provider-1", "modelId": "model-1"},
        }))
    }
}

#[derive(Default)]
pub struct FakeTurns {
    pub busy: Mutex<HashSet<String>>,
    pub started: Mutex<Vec<(String, String, String)>>,
    pub store: Mutex<Option<Arc<ChatStore>>>,
    /// Each started turn's thinking level (`lastParams().thinkingLevel`).
    pub levels: Mutex<Vec<Option<String>>>,
    /// `startThrows`: the runner's start fails after the message is saved.
    pub start_throws: std::sync::atomic::AtomicBool,
    /// `preparedInvocations()`: each skill turn's prepared invocation the lease received.
    pub prepared: Mutex<Vec<aiden_skills::invocation::PreparedInvocation>>,
    /// Each started turn's `questionPromptsUnavailable` (`lastGenerationOptions()`).
    pub question_prompts_unavailable: Mutex<Vec<bool>>,
    /// Each started turn's `inlineVisuals` (`lastParams()`).
    pub inline_visuals: Mutex<Vec<Option<String>>>,
    /// Each started turn's `leadChatTurn`.
    pub lead_chat_turns: Mutex<Vec<bool>>,
    /// Each started turn's `excludeToolNames`.
    pub excluded_tools: Mutex<Vec<std::collections::BTreeSet<String>>>,
    /// Each started turn's `approvalsUnavailable`.
    pub approvals_unavailable: Mutex<Vec<bool>>,
    /// Each started Bot turn's capability audience (`botAudienceId`).
    pub bot_audiences: Mutex<Vec<String>>,
}

impl TurnRunner for FakeTurns {
    fn is_busy(&self, chat_id: &str) -> bool {
        self.busy.lock().unwrap().contains(chat_id)
    }

    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async move {
            self.started.lock().unwrap().push((start.stream_id.clone(), start.chat_id.clone(), start.text.clone()));
            self.levels.lock().unwrap().push(start.thinking_level.clone());
            self.question_prompts_unavailable.lock().unwrap().push(start.question_prompts_unavailable);
            self.inline_visuals.lock().unwrap().push(start.inline_visuals.clone());
            self.lead_chat_turns.lock().unwrap().push(start.lead_chat_turn);
            self.excluded_tools.lock().unwrap().push(start.exclude_tool_names.clone());
            self.approvals_unavailable.lock().unwrap().push(start.approvals_unavailable);
            if let Some(prepared) = start.skill.clone() {
                self.prepared.lock().unwrap().push(prepared);
            }
            if self.start_throws.load(Ordering::SeqCst) {
                return Err(TurnRefusal::Failed("provider setup failed".to_owned()));
            }
            start.owner.send("chat:delta", &json!({"streamId": start.stream_id, "delta": "Answer"})).ok();
            start
                .owner
                .send(
                    "chat:done",
                    &json!({"streamId": start.stream_id, "chat": {"messages": [
                        {"id": "assistant-1", "role": "assistant", "content": "Answer", "createdAt": 4_000.0},
                    ]}}),
                )
                .ok();
            Ok(())
        })
    }

    fn start_bot(&self, start: TurnStart, bot_audience_id: String) -> BoxFut<'_, Result<(), TurnRefusal>> {
        self.bot_audiences.lock().unwrap().push(bot_audience_id);
        self.start(start)
    }

    fn cancel(&self, _stream_id: &str, _owner_document_id: &str) -> bool {
        true
    }

    fn approve(
        &self,
        _approval_id: &str,
        _decision: aiden_remote_proto::dto::ApprovalDecision,
        _owner_document_id: &str,
        _scope: Option<aiden_remote_proto::dto::ApprovalScope>,
    ) -> bool {
        true
    }
}

pub struct Fixture {
    pub service: ChatService,
    pub store: Arc<ChatStore>,
    pub streams: StreamService,
    pub turns: Arc<FakeTurns>,
    pub dir: tempfile::TempDir,
    pub chat_id: String,
}

/// Wraps the real store in the backend the service reads (`onPayloadGet` and friends).
pub type BackendWrap = Box<dyn FnOnce(Arc<ChatStore>) -> Arc<dyn ChatBackend>>;

pub struct FixtureOptions {
    pub messages: Value,
    pub title_pending: bool,
    pub markers: Option<Arc<dyn SummaryMarkers>>,
    pub triage: Option<Arc<dyn aiden_remote_server::chats::SummaryTriage>>,
    /// `attachments`: the one-use upload store the service spends from.
    pub attachments: Option<AttachmentStore>,
    /// The backend over the real store (defaults to the store itself).
    pub backend: Option<BackendWrap>,
    /// `forks`: the fork service and its workspace admission, over the real store.
    pub forks: Option<Box<dyn FnOnce(Arc<ChatStore>) -> aiden_remote_server::chats::ForkDeps>>,
    /// `noWorkspace`: hidden No workspace folders, over the real store.
    pub no_workspace: Option<Box<dyn FnOnce(Arc<ChatStore>) -> aiden_remote_server::chats::NoWorkspace>>,
    /// `modelThinkingLevels` and friends: the model catalog (defaults to [`Catalog`]).
    pub models: Option<Arc<dyn ModelsPort>>,
    /// `deviceSupportsAgentSlider` / `hostHasAgentSlider`.
    pub agent_slider: Option<aiden_remote_server::chats::AgentSlider>,
    /// `chat({ workspaceId })` (defaults to `workspace-1`).
    pub workspace_id: Option<String>,
    /// `chat({ botId })`.
    pub bot_id: Option<String>,
    /// `skillCatalog`, `botSkillCatalog`, `resolveSkillInvocation`, `deviceSupportsSkillInvocation`.
    pub skills: Option<aiden_remote_server::chats::ChatSkills>,
    /// `deviceSupportsQuestionPrompts`.
    pub question_prompts: Option<aiden_remote_server::chats::SkillGrantLookup>,
    /// `contextPressure` (`chat-context-pressure-v1`).
    pub context_pressure: Option<aiden_remote_server::chats::ContextPressureSource>,
    /// `newWorktrees` (`chat:new-worktree`, revision 53).
    pub new_worktrees: Option<aiden_remote_server::chats::NewWorktrees>,
    /// `workspaceFolderRefusal` (revision 64).
    pub workspace_folder_refusal: Option<aiden_remote_server::chats::WorkspaceFolderRefusalPort>,
    /// `deviceSupportsContinueInNewChat` (revision 64).
    pub continue_in_new_chat: Option<aiden_remote_server::chats::SkillGrantLookup>,
    /// `inlineVisuals` (revision 28): the Mac's Appearance setting each turn runs with.
    pub inline_visuals: Option<aiden_remote_server::chats::InlineVisualsLookup>,
    /// `chat_message_sent`'s lookups and sink.
    pub analytics: Option<aiden_remote_server::chats::ChatAnalytics>,
    /// `deviceIsOutsideApp`: whether a device is an outside MCP app.
    pub device_is_outside_app: Option<aiden_remote_server::chats::AsyncFlagLookup>,
}

impl Default for FixtureOptions {
    fn default() -> Self {
        Self {
            messages: json!([]),
            title_pending: false,
            markers: None,
            triage: None,
            attachments: None,
            backend: None,
            forks: None,
            no_workspace: None,
            models: None,
            agent_slider: None,
            workspace_id: None,
            bot_id: None,
            skills: None,
            question_prompts: None,
            context_pressure: None,
            new_worktrees: None,
            workspace_folder_refusal: None,
            continue_in_new_chat: None,
            inline_visuals: None,
            analytics: None,
            device_is_outside_app: None,
        }
    }
}

pub fn fixture(options: FixtureOptions) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("chats")).unwrap();
    let clock = Arc::new(aiden_core::FakeClock::new(5_000));
    let ids = Arc::new(aiden_core::SequentialIds::new(1, 1));
    let store = Arc::new(ChatStore::new(
        dir.path().join("chats"),
        ChatStoreOptions { clock: Some(clock.clone()), ids: Some(ids.clone()), ..ChatStoreOptions::default() },
    ));
    let chat = store
        .create(aiden_chats::store::NewChat {
            workspace_id: Some(options.workspace_id.clone().unwrap_or_else(|| "workspace-1".to_owned())),
            bot_id: options.bot_id.clone(),
            provider_id: Some("provider-1".to_owned()),
            model: Some("model-1".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    for message in options.messages.as_array().cloned().unwrap_or_default() {
        store.append_message(&chat_id, &message, AppendMeta { auto_title: false, ..Default::default() }).unwrap();
    }
    let now = Arc::new(AtomicI64::new(5_000));
    let now_fn = {
        let now = now.clone();
        Arc::new(move || now.load(Ordering::SeqCst)) as Arc<dyn Fn() -> i64 + Send + Sync>
    };
    let turns = Arc::new(FakeTurns { store: Mutex::new(Some(store.clone())), ..FakeTurns::default() });
    let cancel_turns = turns.clone();
    let approve_turns = turns.clone();
    let streams = StreamService::new(StreamOptions::new(
        now_fn.clone(),
        Arc::new(move |s, o| cancel_turns.cancel(s, o)),
        Arc::new(move |a, d, o, sc| approve_turns.approve(a, d, o, sc)),
    ))
    .unwrap();
    let uuid = Arc::new(AtomicU64::new(0));
    let random: Arc<dyn RandomSource> = Arc::new(CountingRandom(AtomicU64::new(1)));
    let backend: Arc<dyn ChatBackend> = match options.backend {
        Some(wrap) => wrap(store.clone()),
        None => store.clone(),
    };
    let service = ChatService::new(ChatServiceDeps {
        store: backend,
        streams: streams.clone(),
        models: options.models.unwrap_or_else(|| Arc::new(Catalog)),
        turns: turns.clone(),
        now: now_fn,
        random,
        uuid: Arc::new(move || format!("{:08}", uuid.fetch_add(1, Ordering::SeqCst) + 1)),
    })
    .unwrap()
    .with_summary_sources(SummarySources {
        title_pending: Arc::new(move |_: &str| options.title_pending),
        active: Arc::new(HashSet::new),
        approvals: Arc::new(HashSet::new),
        inputs: Arc::new(HashSet::new),
        run_times: Arc::new(|_: &str| Option::<RunTimes>::None),
        markers: options.markers,
        triage: options.triage,
    })
    // TS `botTurnAuthorityPreflight ?? (async () => undefined)`.
    .with_bots(ChatBots { turn_preflight: Some(Arc::new(|_| Box::pin(async { Ok(false) }))), ..ChatBots::default() });
    let service = match options.attachments {
        Some(attachments) => service.with_attachments(attachments),
        None => service,
    };
    let service = match options.forks {
        Some(forks) => service.with_forks(forks(store.clone())),
        None => service,
    };
    let service = match options.agent_slider {
        Some(slider) => service.with_agent_slider(slider),
        None => service,
    };
    let service = match options.skills {
        Some(skills) => service.with_skills(skills),
        None => service,
    };
    let service = match options.question_prompts {
        Some(lookup) => service.with_question_prompts(lookup),
        None => service,
    };
    let service = match options.no_workspace {
        Some(no_workspace) => service.with_no_workspace(no_workspace(store.clone())),
        None => service,
    };
    let service = match options.context_pressure {
        Some(source) => service.with_context_pressure(source),
        None => service,
    };
    let service = match options.new_worktrees {
        Some(new_worktrees) => service.with_new_worktrees(new_worktrees),
        None => service,
    };
    let service = match options.workspace_folder_refusal {
        Some(port) => service.with_workspace_folder_refusal(port),
        None => service,
    };
    let service = match options.continue_in_new_chat {
        Some(lookup) => service.with_continue_in_new_chat(lookup),
        None => service,
    };
    let service = match options.inline_visuals {
        Some(lookup) => service.with_inline_visuals(lookup),
        None => service,
    };
    let service = match options.analytics {
        Some(analytics) => service.with_analytics(analytics),
        None => service,
    };
    let service = match options.device_is_outside_app {
        Some(lookup) => service.with_device_is_outside_app(lookup),
        None => service,
    };
    Fixture { service, store, streams, turns, dir, chat_id }
}

pub fn service_error(error: &HostError) -> ErrorCode {
    error.code().unwrap()
}

pub fn summary_page(service: &ChatService, limit: u32, cursor: Option<&str>) -> Value {
    service.list_summaries(limit, cursor).unwrap()
}
