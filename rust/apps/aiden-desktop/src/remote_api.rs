//! The desktop's workspace API for a paired phone, and the bridge back into the desktop's own
//! generation service.
//!
//! Built the way `aiden-server`'s `Host::remote_access` builds its `RemoteApi`
//! (`rust/apps/aiden-server/src/host.rs`): the same `ChatService` over the same chat store and
//! model projection, a `StreamService` whose cancel/approve hooks reach the desktop's started
//! `GenerationService`, `GET /workspaces` over the profile, `GET /models` over the configured
//! providers, and `GET /usage` over the desktop's `UsageStore`.
//!
//! A phone turn is the desktop's own turn: [`DesktopRemoteTurns`] admits it through the shared
//! `ChatTurnAdmission` and registers it with the very `GenerationService` the window sends
//! through, so skills, approval policy, tools, memory, limits and usage recording all apply
//! unchanged. [`DesktopGenerationSink`] mirrors each generation event into the phone's stream and
//! saves the settled reply, then wakes the window so the chat list and open transcript refresh.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_chat_orchestration::host_runs::{HostRunRegistry, HostRunState};
use aiden_chat_orchestration::owner::RemoteGenerationOwnerController;
use aiden_chat_orchestration::{ChatTurnAdmission, CommandSender, GenerationService, GenerationSink};
use aiden_chats::store::{AppendMeta, ChatStore};
use aiden_core::{Clock, IdSource, Platform};
use aiden_generation_core::contracts::{
    AgentCommand, ApprovalDecision as RunDecision, CancelOrigin, GenerationEnd, GenerationEvent, GenerationEventBody,
    GenerationOwner, GenerationOwnerKind,
};
use aiden_json::Value;
use aiden_limits::ports::usage_read;
use aiden_limits::usage_store::UsageStore;
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::HostError;
use aiden_remote_host::chat_progress::{ChatProgressPorts, ChatProgressService};
use aiden_remote_host::chat_progress_authorize::{
    AcquireAuthorization, AuthorizedProgressChat, ChatProgressAuthorizePorts, ChatProgressAuthorizer, DeviceLookup,
    ProgressAuthorizeDevice, ReleaseAuthorization,
};
use aiden_remote_host::host_runs::{
    AskOutcome, HostRunControls, HostRunRegistry as RemoteRunRegistry, HostRunService, HostRunServiceOptions,
    RunInputMode,
};
use aiden_remote_host::operations::ProfileOperations;
use aiden_remote_host::ports::{HostRunsPort, ModelsPort};
use aiden_remote_host::progress_events::ChatProgressEvents;
use aiden_remote_host::state::StateRegistry;
use aiden_remote_host::streams::journal::{DESKTOP_JOURNAL_FILE, StreamJournal};
use aiden_remote_host::streams::project::notification_of;
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_server::access::{RemoteApi, WorkspaceApiBuilder, memoize_workspace_api};
use aiden_remote_server::catalog::{RemoteModels, Workspaces};
use aiden_remote_server::chats::{
    AsyncFlagLookup, ChatAccess, ChatAnalytics, ChatService, ChatServiceDeps, ContextPressureProject,
    ContextPressureSource, RetainedBotChatRequest, SentMessageFacts, SummarySources, TurnRefusal, TurnRunner,
    TurnStart,
};
use aiden_remote_server::router::UsageSource;
use aiden_remote_server::run_records::RunRecordOrigin;
use aiden_remote_server::turn_extensions::RemoteTurnExtensions;
use aiden_remote_server::turn_start::{RemoteTurnEngine, RemoteTurnRoutes, start_remote_turn};
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use aiden_skills::HostSkills;

mod agents;
mod approvals;
pub mod inbox_hints;
mod media;
pub(crate) mod phone_chats;
pub mod push;
pub mod window_inbox;
pub(crate) mod worktrees;

use crate::app::{AppEvent, UiEvent, UiSender};
use crate::turns::generation::{ProviderBook, Sessions};
use crate::turns::reply_visuals::TurnVisuals;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The desktop services a phone's workspace API runs on. Cheap to clone: every field is shared
/// with the window.
#[derive(Clone)]
pub struct DesktopRemoteDeps {
    /// The window's workspace service: a phone's change stops the same things the window's does.
    pub workspaces: Arc<aiden_remote_host::workspace_service::WorkspaceService>,
    /// The window's managed worktrees.
    pub(crate) worktrees: crate::worktree_delete::ManagedWorktrees,
    /// The window's unsaved files: a phone can't remove a workspace that holds one.
    pub unsaved_files: Arc<crate::environment_ui::files::session::UnsavedFiles>,
    /// `workspaceMutationGate`, the one the window's workspace changes hold.
    pub workspace_mutations: Arc<aiden_skills::workspace_gate::WorkspaceMutationGate>,
    /// The desktop's chat store (the same files the window reads and writes).
    pub chats: Arc<ChatStore>,
    /// The configured providers, re-read for every `/models`.
    pub providers: ProviderBook,
    /// The portable configuration (workspaces, `settings.json`).
    pub stores: Arc<aiden_config::PortableConfigStores>,
    /// `usage.json` behind `GET /usage`.
    pub usage: Arc<UsageStore>,
    /// The desktop's persistent Pi journals.
    pub sessions: Arc<Sessions>,
    /// The desktop's tool-effect records.
    pub effects: Arc<aiden_agent_runtime::effects::EffectStore>,
    /// The window's `chatDeletionGate` and post-turn settlement queue drained on phone delete.
    pub deletion: Arc<aiden_chats::deletion::ChatDeletionGate>,
    pub post_turn_settlement: Arc<aiden_chat_orchestration::PostTurnSettlementQueue>,
    /// The window's fork-summary service (set once the background runtime starts).
    pub fork_summaries: Arc<crate::quit::LateSlot<aiden_chat_orchestration::fork_summary::ForkSummaryService>>,
    /// `chatTitleService`: a phone's first turn gets a model-generated title (set in `start`).
    pub titles: Arc<crate::quit::LateSlot<aiden_chat_orchestration::title::ChatTitleService>>,
    /// The cards of helpers, workflow stages and ACP agents, which no generation gate holds.
    pub helper_cards: Arc<crate::turns::acp::DesktopAcpApprovals>,
    /// The helpers of a phone's turn belong to its run, like those of the window's turns.
    pub helpers: Arc<crate::subagents_ui::DesktopSubagentRuntime>,
    /// Chat → bound workspace folder for the coding tools.
    pub tool_folders: Arc<Mutex<HashMap<String, PathBuf>>>,
    /// Chat → (workspace, folder) for the prompt.
    pub chat_workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    /// The desktop's Agent Skills registry (phone skill turns and catalogs).
    pub skills: Option<Arc<HostSkills>>,
    /// The profile's home directory.
    pub home: PathBuf,
    /// The window's read markers and Inbox triage.
    pub inbox: window_inbox::WindowInbox,
    /// The profile folder.
    pub user_data: PathBuf,
    /// The window's Git service: the host feed reads repository identities from its status cache.
    pub git: Arc<aiden_git::GitService>,
    /// The host family (Git's executable/protocol family for workspace summaries).
    pub platform: Platform,
    /// Where the app's stores and window report what paired devices may be showing.
    pub changes: inbox_hints::RemoteChanges,
    /// The window's event loop, woken when a phone turn saves its reply.
    pub ui: UiSender,
    /// Wall clock.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
    /// Randomness (the chat service's cursor key).
    pub random: Arc<dyn RandomSource>,
    /// A phone turn's `ask_user_question` prompts and tool policy (the same
    /// `RemoteTurnExtensions` `aiden serve` runs every turn with). The window's
    /// `DesktopExtensions` delegates to it for the chats a phone's turn is running on.
    pub extensions: Arc<RemoteTurnExtensions>,
    /// The window's turn extensions: a phone's run presents its images and visuals through them.
    pub window_extensions: Arc<crate::turns::extensions::DesktopExtensions>,
    /// The settings and proposal cards a phone's turn shows, saved with its reply like the window's.
    pub shown_cards: crate::app_controls::ShownCards,
    /// `displayImageArtifactStore`.
    pub display_image_artifacts: Arc<aiden_chats::display_image_store::DisplayImageArtifactStore>,
    /// `hostRunRegistry`: a phone's run is journaled like the window's (`origin: "remote"`), so
    /// the Inbox, the Dock badge and `liveRunAttention` see it.
    pub host_runs: Arc<HostRunRegistry>,
    /// `createHostRunRecorders`: the attention registry above and the Remote run journal, written
    /// together so the phone's `/runs/*` routes and the Inbox see the same lifecycle.
    pub run_records: aiden_remote_server::run_records::RunRecorders,
    /// `chatProgressEvents`: the process-local invalidations the paired-device progress channel
    /// subscribes to (turn starts/settles, durable todo publications).
    pub progress_events: Arc<ChatProgressEvents>,
    /// `readTodo(chatId)`: the chat's durable todo journal, projected for progress reads.
    pub todo_snapshots: crate::app::TodoSnapshots,
    /// Every phone request this profile has handled, shared by all its Remote services.
    pub operations: Arc<ProfileOperations>,
    /// `spending`: a chat or Bot over its limit takes no phone turn.
    pub spending: Arc<aiden_limits::spending_service::SpendingService>,
    /// The window's owed-turn runs: the only cards `decideOwedTurnApproval` answers.
    pub owed_runs: aiden_chat_orchestration::owed_turn_approvals::OwedTurnRuns,
    /// Bot chats' gate, pauses and owners; `None` where Bots aren't available.
    pub chat_bots: Option<aiden_remote_server::chats::ChatBots>,
    /// `botSkillCatalog`: the skills a Bot chat shows a phone.
    pub bot_skills: phone_chats::BotSkills,
    /// The pull requests chats follow, read soon after a phone's push.
    pub pr_follows: aiden_github::follow_through::pull_request_follows::PullRequestFollows,
    /// This computer's Bots as a paired computer lists them; `None` where Bots aren't available.
    pub bot_feed: Option<Arc<crate::bots::remote_lists::RemoteBotFeed>>,
    /// Sends the alerts of paired phones, and what this computer's Bots alert about.
    pub push_sender: Arc<dyn aiden_remote_server::push::PushSender>,
    pub bot_push: Option<push::BotPushSources>,
    /// Optional guard refusing deletion of an active chat.
    pub chat_delete_guard: aiden_remote_server::chat_deletion::ChatDeleteGuard,
    /// Shared attachment store across workspace chats and Bot sessions (revoked on device unlink).
    pub attachments: Arc<aiden_remote_host::attachments::AttachmentStore>,
    /// The window's helpers: a phone reads and controls them as the Subagents panel does. Weak, as
    /// the helpers' model runtime reaches back to these services.
    pub subagents: std::sync::Weak<crate::subagents_ui::DesktopSubagentRuntime>,
    /// The window's background jobs (`GET /chats/{id}/jobs`).
    pub background_jobs: std::sync::Weak<aiden_chat_orchestration::background_jobs::BackgroundJobs>,
}

impl DesktopRemoteDeps {
    /// Answers a card that a helper, workflow stage or ACP agent waits on, if it is one, and
    /// closes its Inbox row.
    fn answer_helper_card(&self, approval_id: &str, decision: RunDecision, resolution: &'static str) -> bool {
        if !self.helper_cards.resolve(approval_id, decision) {
            return false;
        }
        self.run_records.approval_resolved(approval_id, resolution);
        self.ui.try_send(UiEvent::App(AppEvent::PendingAttentionChanged));
        true
    }
}

/// The started generation service a phone turn registers with.
#[derive(Clone)]
struct TurnEngine {
    commands: CommandSender,
    service: GenerationService,
    admission: ChatTurnAdmission,
}

/// One live phone turn.
#[derive(Clone)]
struct Route {
    controller: Arc<RemoteGenerationOwnerController>,
    chat_id: String,
    turn_id: String,
    /// The model the turn ran on, saved with the reply.
    model: String,
}

/// The chats and workspaces of `base` with this computer's Bots.
struct DesktopHostFeedSource {
    base: aiden_remote_host::workspace_application::ClosureHostFeedSource,
    bots: Option<Arc<crate::bots::remote_lists::RemoteBotFeed>>,
}

impl aiden_remote_host::host_feed::HostFeedSource for DesktopHostFeedSource {
    fn read(&self) -> BoxFut<'_, Result<aiden_remote_host::host_feed::HostFeedState, HostError>> {
        Box::pin(async move {
            let mut state = self.base.read().await?;
            if let Some(bots) = &self.bots {
                let rows = bots.rows().await?;
                state.bots = rows.legacy;
                state.handoff_bots = Some(rows.handoffs);
            }
            Ok(state)
        })
    }
}

/// The live phone streams and the settled-reply writer. The generation sink holds this (not the
/// runtime) so the started service never owns itself through the sink.
pub struct DesktopRemoteMirror {
    deps: DesktopRemoteDeps,
    routes: Mutex<HashMap<String, Route>>,
    /// The started generation service, for the phone turns' visible-turn leases. Set by
    /// [`DesktopRemoteRuntime::attach`].
    service: crate::quit::LateSlot<GenerationService>,
}

impl DesktopRemoteMirror {
    fn new(deps: &DesktopRemoteDeps) -> Self {
        Self { deps: deps.clone(), routes: Mutex::new(HashMap::new()), service: crate::quit::LateSlot::default() }
    }

    fn set_service(&self, service: GenerationService) {
        self.service.set(service);
    }

    fn insert_route(&self, stream_id: String, route: Route) {
        lock(&self.routes).insert(stream_id, route);
    }

    fn remove_route(&self, stream_id: &str) {
        lock(&self.routes).remove(stream_id);
    }

    /// Whether `stream_id` is a paired phone's live run (the window follows it read-only).
    pub fn is_phone_stream(&self, stream_id: &str) -> bool {
        lock(&self.routes).contains_key(stream_id)
    }

    /// The route for `stream_id`, for the runner's cancel/approve paths.
    fn route(&self, stream_id: &str) -> Option<Route> {
        lock(&self.routes).get(stream_id).cloned()
    }

    /// Mirrors one generation event into its phone stream, saving the settled reply first. Called
    /// from the desktop's generation sink for every run; only registered phone streams are
    /// touched, so the window's own turns pass through unchanged.
    pub fn publish_generation(&self, event: &GenerationEvent) {
        let route = self.route(&event.stream_id);
        let Some(route) = route else { return };
        let mut event = event.clone();
        let terminal = matches!(event.body, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. });
        let saved = match &mut event.body {
            GenerationEventBody::Done(end) | GenerationEventBody::Error { end, .. } if end.chat.is_none() => {
                self.save_reply(&event.stream_id, &route, end)
            }
            _ => Ok(()),
        };
        // A reply that finished but could not be saved is reported, never sent as `done`.
        if let Err(error) = &saved {
            eprintln!("[pi] Could not persist response for stream {}: {error}", event.stream_id);
            aiden_chat_orchestration::reply::report_unsaved_reply(&mut event.body);
        }
        if let Some((channel, payload)) = notification_of(&event) {
            // `recordRunNotification(registry, streamId, channel, payload)`.
            self.deps.run_records.publish(&event.stream_id, channel, &Value::Object(payload.clone()));
            if matches!(event.body, GenerationEventBody::Approval(_)) {
                self.deps.ui.try_send(UiEvent::App(AppEvent::PendingAttentionChanged));
            }
            route.controller.owner.send(channel, &Value::Object(payload)).ok();
        }
        if let GenerationEventBody::ApprovalWithdrawn { approval_id, .. } = &event.body {
            self.deps.run_records.resolve_attention(approval_id);
            // The phone's stream lets go of a card that was answered here or withdrawn.
            let withdrawn = aiden_json::json!({ "approvalId": approval_id.as_str() });
            route.controller.owner.send("chat:approval-withdrawn", &withdrawn).ok();
            self.deps.ui.try_send(UiEvent::App(AppEvent::PendingAttentionChanged));
        }
        if terminal {
            // `recordRunSettled`: whatever the run still held is moot.
            self.deps.run_records.settle(&event.stream_id);
            self.deps.progress_events.settle(&route.chat_id, &event.stream_id);
            self.remove_route(&event.stream_id);
            self.deps.extensions.end_turn(&route.chat_id, &event.stream_id);
            route.controller.invalidate();
            self.deps.ui.try_send(UiEvent::App(AppEvent::RemoteChatChanged {
                chat_id: route.chat_id.clone(),
                stream_id: Some(event.stream_id.clone()),
            }));
        }
    }

    /// `persistAssistant` for a phone run: the saved message carries the model, timeline and
    /// provider failure, and its visible-turn lease commits (or reconciles) in the chat's Pi
    /// journal once.
    fn save_reply(&self, stream_id: &str, route: &Route, end: &mut GenerationEnd) -> Result<(), String> {
        let service = self.service.get();
        let visuals = TurnVisuals::take(&self.deps.window_extensions, &route.chat_id);
        let cards = self.deps.shown_cards.take(&route.chat_id);
        if !aiden_chat_orchestration::reply::should_save_reply(end) && visuals.is_empty() && cards.is_empty() {
            if let Some(service) = &service {
                service.rollback_visible_turn(stream_id, false);
            }
            return Ok(());
        }
        let message_id = format!("message_{}", self.deps.ids.uuid());
        let mut message = aiden_chat_orchestration::reply::assistant_reply(
            &message_id,
            end,
            Some(route.model.as_str()),
            self.deps.clock.now_ms() as f64,
        );
        visuals.attach(&mut message, end.public_tool_call_ids.as_ref());
        cards.attach(&mut message);
        let chat = match self.deps.chats.append_message(
            &route.chat_id,
            &message,
            AppendMeta { auto_title: false, ..Default::default() },
        ) {
            Ok(chat) => chat,
            Err(error) => {
                if let Some(service) = service {
                    service.rollback_visible_turn(stream_id, true);
                }
                return Err(error.to_string());
            }
        };
        let marked = self.deps.sessions.mark_visible_message(&route.chat_id, &message_id).unwrap_or(false);
        if let Some(service) = service {
            service.commit_visible_turn(stream_id, &message_id, marked);
        }
        end.chat = Some(Value::Object(chat));
        visuals.settle_remote(&self.deps, &route.chat_id, &message_id);
        Ok(())
    }
}

/// The desktop half of a paired phone's workspace API.
pub struct DesktopRemoteRuntime {
    deps: DesktopRemoteDeps,
    /// Shared with the turn runner (never the runtime itself, so the served API it keeps for
    /// revocation does not own the runtime back).
    engine: Arc<Mutex<Option<TurnEngine>>>,
    mirror: Arc<DesktopRemoteMirror>,
    /// The API the current Remote instance serves, for the revocation transaction.
    served: Mutex<Option<RemoteApi>>,
    /// The run journal's service (`/runs/*`), built once per runtime.
    host_runs_service: std::sync::OnceLock<Arc<HostRunService>>,
    /// The progress projection (`/chats/{id}/progress/events`), built once per runtime.
    chat_progress: std::sync::OnceLock<Arc<ChatProgressService>>,
    /// The live host feed (`GET /host/events`).
    host_feed: std::sync::OnceLock<Arc<aiden_remote_host::host_feed::HostFeedService>>,
    /// The phones' change hints (`GET /inbox/events`), built once per runtime.
    inbox_hints: std::sync::OnceLock<aiden_remote_host::inbox_hints::InboxHints>,
    /// The phones' alerts (`/device/push*`), built once per runtime.
    push: std::sync::OnceLock<push::DesktopPush>,
    /// The chat-index and run-journal listeners that invalidate the host feed.
    host_feed_hooks: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    /// `llmClient.answerQuestionnaireAsHost` for the window's own runs (set once the window's
    /// extensions exist): a paired controller answers a window run's question.
    window_questions: std::sync::OnceLock<WindowQuestionAnswer>,
    /// `POST /providers`, attached once the app's provider services exist (`set_provider_services`).
    provider_creation: std::sync::OnceLock<Arc<aiden_remote_server::providers::RemoteProviderService>>,
    /// NOTE D-remote-d: the window's keep-awake controller for `/server/keep-awake`, filled in `App::start`.
    keep_awake: std::sync::OnceLock<crate::keep_awake::KeepAwakeSlot>,
}

impl DesktopRemoteRuntime {
    /// The desktop's Remote workspace surface over this runtime's profile: `config.json`
    /// workspaces, the approved-root browser, and the cached Git summaries.
    pub fn remote_workspaces(
        self: &Arc<Self>,
        instance_id: String,
        registry: Arc<StateRegistry>,
        runtime: tokio::runtime::Handle,
    ) -> Arc<crate::remote_workspaces::DesktopRemoteWorkspaces> {
        let platform = match self.deps.platform {
            Platform::MacOs => aiden_git::ExecPlatform::Darwin,
            Platform::Linux => aiden_git::ExecPlatform::Linux,
            Platform::Other => aiden_git::ExecPlatform::Windows,
        };
        let git = Arc::new(aiden_git::GitService::new(aiden_git::GitServiceOptions {
            git_binary: None,
            max_buffer_bytes: None,
            read_timeout_ms: None,
            env: aiden_core::EnvSnapshot::capture_all(),
            platform,
            clock: Arc::clone(&self.deps.clock),
            resolver: Arc::new(aiden_git::GitExecutableResolver::system(Arc::clone(&self.deps.clock))),
        }));
        let cache = Arc::new(aiden_worktrees::remote_git_cache::RemoteWorkspaceGitCache::with_git_service(git));
        crate::remote_workspaces::DesktopRemoteWorkspaces::new(
            self.deps.stores.clone(),
            self.deps.ids.clone(),
            self.deps.clock.clone(),
            self.deps.home.clone(),
            self.deps.user_data.clone(),
            &self.deps.operations.open_or_refuse(),
            instance_id,
            registry,
            runtime,
            Some(cache),
            crate::remote_workspaces::DesktopWorkspaceHooks {
                workspaces: Some(Arc::clone(&self.deps.workspaces)),
                unsaved_files: Arc::clone(&self.deps.unsaved_files),
                chats: Some(Arc::clone(&self.deps.chats)),
                // TS `notifyChanged: () => broadcast("workspaces:changed")`: the host feed
                // re-reads its workspaces and the window reloads its sidebar and chat list
                // (`renderer/main/root-view.tsx` invalidates both queries).
                notify_changed: Some({
                    let feed = self.host_feed();
                    let ui = self.deps.ui.clone();
                    Arc::new(move || {
                        feed.invalidate();
                        ui.try_send(UiEvent::App(AppEvent::WorkspacesChanged));
                    })
                }),
                // TS `clone: workspaceIntakeService.clone`: the approved-folder `git clone`,
                // environment files and registration, killed when the request closes.
                clone: Some(Arc::new(aiden_remote_host::workspace_application::GitProjectClone::new(
                    self.deps.stores.clone(),
                    Arc::clone(&self.deps.ids),
                    Arc::clone(&self.deps.clock),
                    aiden_core::EnvSnapshot::capture_all(),
                ))),
                worktrees: Some(worktrees::managed_worktrees(&self.deps)),
                on_pushed: Some({
                    let follows = self.deps.pr_follows.clone();
                    Arc::new(move |pushed: &aiden_git::PushResult| {
                        follows.nudge_after_push(pushed.pull_request_repository.as_deref());
                    })
                }),
            },
        )
    }

    /// `AidenRemoteHostFeedService` (TS `aiden-remote-service-main.ts`): every listed chat from
    /// the served chat service's summary freeze, this profile's workspaces with the effective
    /// approval mode, live runs and attention summaries from the run journal. The chat index,
    /// a Remote workspace change and every run change reach it as in TS.
    pub fn host_feed(self: &Arc<Self>) -> Arc<aiden_remote_host::host_feed::HostFeedService> {
        use aiden_remote_host::host_feed::{FeedLiveRun, HostFeedOptions, HostFeedService, HostFeedState};
        let mut created = false;
        let feed = Arc::clone(self.host_feed.get_or_init(|| {
            created = true;
            let runtime = Arc::downgrade(self);
            let stores = self.deps.stores.clone();
            let git = Arc::clone(&self.deps.git);
            let chat_store = Arc::clone(&self.deps.chats);
            let source = aiden_remote_host::workspace_application::ClosureHostFeedSource::new(Arc::new(move || {
                let chats = runtime
                    .upgrade()
                    .and_then(|runtime| lock(&runtime.served).as_ref().and_then(|api| api.chats.clone()));
                // Before the API is served there is no chat to announce yet.
                let (summaries, bot_chat_ids) = match chats {
                    Some(chats) => chats.host_feed_chats()?,
                    None => (Vec::new(), std::collections::HashSet::new()),
                };
                let approval = crate::remote_workspaces::desktop_approval_mode(&stores);
                let all: Vec<aiden_json::Object> = stores
                    .list_workspaces()
                    .map_err(|error| HostError::msg(error.to_string()))?
                    .into_iter()
                    .filter_map(|workspace| workspace.as_object().cloned())
                    .collect();
                let workspaces = crate::remote_workspaces::remote_visible_workspaces(&chat_store, &all)
                    .into_iter()
                    .map(|workspace| {
                        let mut row = aiden_remote_host::workspaces::project_workspace(&workspace, approval, None);
                        // `repositoryIdentity: gitCachedRepositoryIdentity`.
                        let identity = workspace
                            .get("folderPath")
                            .and_then(Value::as_str)
                            .filter(|folder| !folder.is_empty())
                            .and_then(|folder| git.cached_repository_identity(std::path::Path::new(folder)));
                        if let (Some(identity), Some(row)) = (identity, row.as_object_mut()) {
                            let mut repository = aiden_json::Object::new();
                            repository.insert("canonicalKey", identity.canonical_key.into());
                            repository.insert("relativePath", identity.relative_path.into());
                            row.insert("repository", Value::Object(repository));
                        }
                        row
                    })
                    .collect();
                Ok(HostFeedState { summaries, bot_chat_ids, workspaces, bots: Vec::new(), handoff_bots: None })
            }));
            let journal = self.deps.run_records.journal().cloned();
            let attention_runs = Arc::clone(&self.deps.host_runs);
            let attention_journal = journal.clone();
            let live_journal = journal.clone();
            Arc::new(HostFeedService::new(HostFeedOptions {
                source: Arc::new(DesktopHostFeedSource { base: source, bots: self.deps.bot_feed.clone() }),
                now: {
                    let clock = Arc::clone(&self.deps.clock);
                    Arc::new(move || clock.now_ms())
                },
                heartbeat_ms: Some(15_000),
                drain_timeout_ms: None,
                debounce_ms: None,
                max_events: None,
                max_bytes: None,
                snapshot_chunk_bytes: None,
                epoch: None,
                // `liveRunAttention(run.chatId, hostRunRegistry)?.summary`.
                attention_summary: Some(Arc::new(move |run_id: &str| {
                    let chat_id = attention_journal
                        .as_ref()
                        .and_then(|journal| journal.summary(run_id).map(|run| run.chat_id))
                        .or_else(|| attention_runs.summary(run_id).map(|run| run.chat_id))?;
                    aiden_chat_orchestration::pending_attention::live_run_attention(&chat_id, &attention_runs)
                        .and_then(|attention| attention.summary)
                })),
                // `liveRuns: () => hostRunRegistry.list()`.
                live_runs: live_journal.map(|journal| {
                    Arc::new(move || {
                        journal
                            .list()
                            .into_iter()
                            .map(|run| FeedLiveRun {
                                chat_id: run.chat_id,
                                run_id: run.run_id,
                                state: run.state.as_str().to_owned(),
                            })
                            .collect()
                    }) as Arc<dyn Fn() -> Vec<FeedLiveRun> + Send + Sync>
                }),
            }))
        }));
        if created {
            let mut hooks = lock(&self.host_feed_hooks);
            // `chatStore.onIndexChanged(() => hostFeed.invalidate())`.
            let index = {
                let feed = Arc::clone(&feed);
                self.deps.chats.on_index_changed(move || feed.invalidate())
            };
            hooks.push(Box::new(move || drop(index)));
            // `bots:changed` and `bots:attention`.
            if let Some(bots) = &self.deps.bot_feed {
                let runtime = Arc::downgrade(self);
                bots.on_change(Arc::new(move || {
                    if let Some(runtime) = runtime.upgrade() {
                        runtime.note_change(inbox_hints::RemoteChange::Bots);
                    }
                }));
            }
            // `hostRunRegistry.onChange((summary, removed) => hostFeed.noteRun(summary, removed))`.
            if let Some(journal) = self.deps.run_records.journal() {
                let noted = Arc::clone(&feed);
                hooks.push(journal.on_change(Arc::new(move |summary, removed| noted.note_run(summary, removed))));
            }
        }
        feed
    }

    /// A runtime over the desktop's services; [`Self::attach`] connects the generation service
    /// once it has started.
    pub fn new(deps: DesktopRemoteDeps) -> Self {
        let mirror = Arc::new(DesktopRemoteMirror::new(&deps));
        Self {
            deps,
            engine: Arc::new(Mutex::new(None)),
            mirror,
            served: Mutex::new(None),
            host_runs_service: std::sync::OnceLock::new(),
            chat_progress: std::sync::OnceLock::new(),
            host_feed: std::sync::OnceLock::new(),
            inbox_hints: std::sync::OnceLock::new(),
            push: std::sync::OnceLock::new(),
            host_feed_hooks: Mutex::new(Vec::new()),
            window_questions: std::sync::OnceLock::new(),
            provider_creation: std::sync::OnceLock::new(),
            keep_awake: std::sync::OnceLock::new(),
        }
    }

    /// NOTE D-remote-d: the window's live controller (TS `keepAwake: { holding, apply }`).
    pub fn set_keep_awake(&self, slot: crate::keep_awake::KeepAwakeSlot) {
        drop(self.keep_awake.set(slot));
    }

    /// Connects `answerQuestionnaireAsHost` for the window's runs (see `window_questions`); the
    /// first connection wins.
    pub fn set_window_questions(&self, answer: WindowQuestionAnswer) {
        self.window_questions.set(answer).ok();
    }

    /// Attaches the provider services `POST /providers` saves through (once).
    pub fn set_provider_services(&self, services: crate::providers::services::ProviderServices) {
        drop(
            self.provider_creation
                .set(crate::remote_providers::desktop_provider_service(services, self.deps.ui.clone())),
        );
    }

    /// `providers` (`AidenRemoteProviderService`), when the app attached its provider services.
    pub fn provider_creation(&self) -> Option<Arc<dyn aiden_remote_host::ports::ProvidersPort>> {
        self.provider_creation
            .get()
            .map(|service| Arc::clone(service) as Arc<dyn aiden_remote_host::ports::ProvidersPort>)
    }

    /// NOTE R-remote/F5: `schedules` (`AidenRemoteScheduleService` over the desktop scheduler and
    /// `settings.json`), with the same model resolution phone turns use.
    pub fn schedules(&self) -> Arc<dyn aiden_remote_host::ports::SchedulesPort> {
        let slot = self.keep_awake.get().cloned().unwrap_or_default();
        let holding_slot = slot.clone();
        let apply_slot = slot.clone();
        let keep_awake = aiden_schedule::remote_schedules::RemoteKeepAwakeHost {
            supported: aiden_profile::capabilities::current_host_capabilities().keep_awake,
            holding: Some(Arc::new(move || holding_slot.holding())),
            apply: Some(Arc::new(move |enabled: bool| apply_slot.set_enabled(enabled))),
        };
        crate::remote_schedules::desktop_schedules_port(
            Arc::clone(&self.deps.stores),
            self.deps.ui.clone(),
            self.deps.home.clone(),
            remote_models(&self.deps),
            keep_awake,
            &self.deps.operations.open_or_refuse(),
        )
    }

    /// `memorySettings` (`AidenRemoteMemorySettingsService` over `settings.json`): a saved change
    /// reaches the window as an app-control change, so its Memory switch reloads.
    pub fn memory_settings(&self) -> Arc<dyn aiden_remote_host::memory_settings::MemorySettingsPort> {
        let ui = self.deps.ui.clone();
        aiden_remote_server::catalog::ConfigMemorySettings::service(
            self.deps.stores.clone(),
            Arc::new(move || {
                ui.try_send(UiEvent::App(AppEvent::AppControlChanged {
                    control: "memory.enabled".to_owned(),
                    value: Value::Null,
                }));
            }),
        )
    }

    /// `approvalSettings` (`approvals:settings`, revision 61) and `backgroundJobs` (`chat:jobs`,
    /// revision 49).
    pub fn serve_settings_and_jobs(&self, extensions: &mut aiden_remote_server::router::RouterExtensions) {
        extensions.approval_settings = Some(approvals::service(&self.deps));
        extensions.background_jobs = phone_chats::background_jobs(&self.deps);
    }

    /// `revokeAidenRemoteRuntimeDevice` (as `aiden serve`'s `Host::revoke_device`): commits
    /// `revokedAt` first, then cancels and removes the device's streams (which stops their runs
    /// through the cancel hook), denies its pending approvals and questions, and drops its
    /// one-use uploads. Before any API was served only the device state changes.
    pub async fn revoke_device(&self, registry: &StateRegistry, device_id: &str) -> Result<bool, String> {
        struct NoWorkspaceOwners;
        impl aiden_remote_host::revocation::DeviceResource for NoWorkspaceOwners {
            fn revoke_device(&self, _device_id: &str) {}
        }
        // Before the revocation fence and after it: a subscription admitted in between ends too.
        self.end_device_subscriptions(device_id);
        let served = lock(&self.served).clone();
        let streams = served.as_ref().and_then(|api| api.streams.clone());
        let chats = served.as_ref().and_then(|api| api.chats.clone());
        let resources = aiden_remote_host::revocation::RevocationResources {
            state: registry,
            streams: streams.as_ref(),
            chats: chats.as_deref().map(|chats| chats as &dyn aiden_remote_host::revocation::DeviceResource),
            workspace_owners: &NoWorkspaceOwners,
        };
        let revoked = aiden_remote_host::revocation::revoke_runtime_device(&resources, device_id).await;
        self.end_device_subscriptions(device_id);
        revoked.map_err(|error| error.to_string())
    }

    /// The phone-stream mirror the generation sink holds.
    pub fn mirror(&self) -> Arc<DesktopRemoteMirror> {
        Arc::clone(&self.mirror)
    }

    /// `hostRuns` (`AidenRemoteHostRunService`): run streams and controls over the desktop's own
    /// journal, built once per runtime. Every start/notification/settle reaches the journal through
    /// [`RunRecorders`], so a window run, an owed run and a phone run are all observable.
    pub fn host_run_service(self: &Arc<Self>) -> Arc<dyn HostRunsPort> {
        let service = self.host_runs_service.get_or_init(|| {
            let registry = self.deps.run_records.journal().cloned().unwrap_or_else(|| {
                Arc::new(RemoteRunRegistry::new(aiden_remote_host::host_runs::HostRunOptions::new({
                    let clock = Arc::clone(&self.deps.clock);
                    Arc::new(move || clock.now_ms() as f64)
                })))
            });
            let cancel = {
                let runtime = Arc::downgrade(self);
                Arc::new(move |run_id: &str| runtime.upgrade().is_some_and(|runtime| runtime.cancel_host_run(run_id)))
            };
            let approve = {
                let runtime = Arc::downgrade(self);
                Arc::new(
                    move |_run_id: &str,
                          chat_id: &str,
                          approval_id: &str,
                          allow: bool,
                          scope: Option<ToolApprovalScope>| {
                        // TS `approveAsHost`: "Allow in this workspace" is answered on the host.
                        if scope == Some(ToolApprovalScope::Workspace) {
                            return false;
                        }
                        let decision = if allow { ApprovalDecision::Allow } else { ApprovalDecision::Deny };
                        let scope = match scope {
                            Some(ToolApprovalScope::Chat) => Some(ApprovalScope::Chat),
                            Some(ToolApprovalScope::Always) => Some(ApprovalScope::Always),
                            _ => None,
                        };
                        // A phone-owned approval settles through the stream service; an owed turn's
                        // approval MUST go exclusively through `decide_owed_turn_approval` so a
                        // refusal (wrong chat, expired card, or `Allow` on `classify`/`generate_image`)
                        // can never fall through to `approve_window_run_as_host` and bypass checks.
                        runtime.upgrade().is_some_and(|runtime| {
                            if runtime.is_owed_turn_approval(approval_id) {
                                runtime.decide_owed_turn_approval(chat_id, approval_id, decision, scope)
                            } else {
                                runtime.respond_approval_from_host(chat_id, approval_id, decision, scope)
                                    || runtime.approve_window_run_as_host(chat_id, approval_id, decision, scope)
                            }
                        })
                    },
                )
            };
            let answer = {
                let runtime = Arc::downgrade(self);
                Arc::new(move |_run_id: &str, chat_id: &str, prompt_id: &str, response: &Value| {
                    let Some(runtime) = runtime.upgrade() else { return AskOutcome::Rejected };
                    if runtime.is_owed_turn_question(prompt_id) {
                        return if runtime.answer_owed_turn_question(chat_id, prompt_id, response) {
                            AskOutcome::Answered
                        } else {
                            AskOutcome::Rejected
                        };
                    }
                    let outcome = runtime.answer_phone_question(chat_id, prompt_id, response);
                    if outcome != AskOutcome::Rejected {
                        return outcome;
                    }
                    // `answerQuestionnaireAsHost`: a window run's question, no owner check.
                    runtime.window_questions.get().map_or(AskOutcome::Rejected, |answer| answer(prompt_id, response))
                })
            };
            let admit_input = {
                let runtime = Arc::downgrade(self);
                Arc::new(move |stream_id: &str, chat_id: &str, mode: RunInputMode, text: &str| {
                    let target = runtime.upgrade();
                    let service = target.as_ref().and_then(|runtime| runtime.engine().map(|engine| engine.service));
                    let owner_document_id = target.as_ref().map_or_else(
                        || crate::app::owner().id.clone(),
                        |runtime| runtime.run_owner_document(stream_id),
                    );
                    let mode = match mode {
                        RunInputMode::Steer => aiden_remote_proto::dto::RunInputMode::Steer,
                        RunInputMode::Queue => aiden_remote_proto::dto::RunInputMode::Queue,
                    };
                    let input = aiden_remote_host::streams::StreamInput {
                        stream_id: stream_id.to_owned(),
                        chat_id: chat_id.to_owned(),
                        mode,
                        text: text.to_owned(),
                        owner_document_id,
                        from_lead_chat: false,
                    };
                    Box::pin(async move {
                        let result = aiden_remote_server::turn_input::admit_stream_input(service, &input)
                            .await
                            .map_err(|_| HostError::msg("The run input outcome is unknown."))?;
                        let admission = aiden_remote_server::turn_input::input_admission(result);
                        Ok::<_, aiden_remote_host::HostError>(aiden_remote_host::host_runs::InputAdmission {
                            admitted: admission.admitted,
                            queue: admission.queue.map(|queue| {
                                match queue {
                                    aiden_remote_proto::dto::StreamInputQueue::Steer => "steer",
                                    aiden_remote_proto::dto::StreamInputQueue::FollowUp => "follow-up",
                                }
                                .to_owned()
                            }),
                            reason: admission.reason.map(|reason| {
                                match reason {
                                    aiden_remote_proto::dto::StreamInputRejection::RunNotActive => "run_not_active",
                                    aiden_remote_proto::dto::StreamInputRejection::Cancelled => "cancelled",
                                    aiden_remote_proto::dto::StreamInputRejection::Capacity => "capacity",
                                    aiden_remote_proto::dto::StreamInputRejection::Invalid => "invalid",
                                }
                                .to_owned()
                            }),
                            committed: admission.committed,
                            message_id: admission.message_id,
                        })
                    })
                        as BoxFut<'static, aiden_remote_host::HostResult<aiden_remote_host::host_runs::InputAdmission>>
                })
            };
            let now = {
                let clock = Arc::clone(&self.deps.clock);
                Arc::new(move || clock.now_ms() as f64)
            };
            Arc::new(HostRunService::new(HostRunServiceOptions {
                registry,
                controls: HostRunControls { cancel, approve, answer, admit_input },
                now,
                idempotency_ttl_ms: 600_000.0,
            }))
        });
        Arc::clone(service) as Arc<dyn HostRunsPort>
    }

    /// The progress projection over the desktop's durable todo journal, the same authorizer
    /// `aiden serve` builds, and the desktop's chat store.
    pub fn chat_progress_service(
        self: &Arc<Self>,
        registry: Arc<StateRegistry>,
        instance_id: String,
    ) -> Arc<ChatProgressService> {
        Arc::clone(self.chat_progress.get_or_init(|| {
            let events = Arc::clone(&self.deps.progress_events);
            let acquire: AcquireAuthorization = {
                let registry = Arc::clone(&registry);
                Arc::new(move |device_id: &str| {
                    registry
                        .acquire_device_authorization(device_id, false)
                        .map(|held| Box::new(move || drop(held)) as ReleaseAuthorization)
                        .map_err(|error| HostError::msg(error.to_string()))
                })
            };
            let device: DeviceLookup = {
                let registry = Arc::clone(&registry);
                Arc::new(move |device_id: &str| {
                    let registry = Arc::clone(&registry);
                    let device_id = device_id.to_owned();
                    Box::pin(async move {
                        let snapshot = registry.snapshot().await.map_err(|error| HostError::msg(error.to_string()))?;
                        Ok(snapshot.devices.iter().find(|entry| entry.id == device_id).map(|entry| {
                            ProgressAuthorizeDevice {
                                id: entry.id.clone(),
                                revoked_at: entry.revoked_at.map(|millis| millis as f64),
                                capabilities: entry.capabilities.clone(),
                                accepts_progress_capabilities: entry.accepts_progress_capabilities,
                            }
                        }))
                    })
                })
            };
            let chat_metadata = {
                let chats = Arc::clone(&self.deps.chats);
                Arc::new(move || {
                    let chats = Arc::clone(&chats);
                    Box::pin(async move {
                        let metadata =
                            chats.list_summary_metadata().map_err(|error| HostError::msg(error.to_string()))?;
                        Ok(metadata
                            .iter()
                            .map(aiden_remote_host::chat_progress_authorize::progress_chat_meta)
                            .collect())
                    })
                        as BoxFut<
                            'static,
                            aiden_remote_host::HostResult<
                                Vec<aiden_remote_host::chat_progress_authorize::ProgressChatMeta>,
                            >,
                        >
                })
            };
            let read_chat = {
                let chats = Arc::clone(&self.deps.chats);
                Arc::new(move |chat_id: String| {
                    let chats = Arc::clone(&chats);
                    Box::pin(async move {
                        let chat = chats.get(&chat_id).map_err(|error| HostError::msg(error.to_string()))?;
                        Ok(chat.map(Value::Object))
                    }) as BoxFut<'static, aiden_remote_host::HostResult<Option<Value>>>
                })
            };
            // The served chat service exists only after this one; without it no Bot chat is readable.
            let served = Arc::downgrade(self);
            let authorize_bot = Arc::new(move |device_id: String, chat_id: String, bot_id: String| {
                let api = served.upgrade().and_then(|runtime| lock(&runtime.served).clone());
                Box::pin(async move {
                    let Some(chats) = api.and_then(|api| api.chats) else { return Ok(false) };
                    let request = RetainedBotChatRequest {
                        device_id,
                        chat_id,
                        bot_id,
                        access: ChatAccess::Read,
                        host_owner: false,
                    };
                    Ok(chats.authorize_retained_bot_chat(request).await)
                }) as BoxFut<'static, aiden_remote_host::HostResult<bool>>
            });
            let authorizer = Arc::new(ChatProgressAuthorizer::new(ChatProgressAuthorizePorts {
                acquire_device_authorization: acquire,
                device,
                chat_metadata,
                read_chat,
                authorize_retained_bot_chat: authorize_bot,
                events: Arc::clone(&events),
            }));
            let authorize = {
                let authorizer = Arc::clone(&authorizer);
                Arc::new(move |device_id: String, chat_id: String, capability| {
                    let authorizer = Arc::clone(&authorizer);
                    Box::pin(async move { authorizer.authorize(&device_id, &chat_id, capability).await })
                        as BoxFut<'static, aiden_remote_host::HostResult<AuthorizedProgressChat>>
                })
            };
            let todo_snapshots = Arc::clone(&self.deps.todo_snapshots);
            let read_todo = Arc::new(move |chat_id: String| {
                let value = todo_snapshots(&chat_id).unwrap_or(Value::Null);
                Box::pin(async move { Ok(value) }) as BoxFut<'static, aiden_remote_host::HostResult<Value>>
            });
            let now = {
                let clock = Arc::clone(&self.deps.clock);
                Arc::new(move || clock.now_ms() as f64)
            };
            let app_controls_enabled = Some(crate::app_proposals::controls_enabled(Arc::clone(&self.deps.stores)));
            let ports = ChatProgressPorts { instance_id, authorize, app_controls_enabled, read_todo, events, now };
            Arc::new(ChatProgressService::new(ports, self.deps.ids.uuid()).with_agent_ports(agents::agent_ports(self)))
        }))
    }

    /// The generation owner a run answers under: a phone run's Remote owner, otherwise the
    /// desktop window's renderer document.
    fn run_owner_document(&self, stream_id: &str) -> String {
        self.mirror
            .route(stream_id)
            .map_or_else(|| crate::app::owner().id.clone(), |route| route.controller.owner.document_id().to_owned())
    }

    /// `llmClient.cancel(runId, "user_stop")`: stop whichever run this is, never another device's
    /// authority. A phone run stops under its Remote owner; a window or owed run under the
    /// window's renderer owner (the same owner its `Stop` uses).
    fn cancel_host_run(&self, stream_id: &str) -> bool {
        // The run of a helper's waiting card: Stop refuses the card.
        if self.deps.helper_cards.stop_card_run(stream_id) {
            return true;
        }
        let Some(engine) = self.engine() else { return false };
        if let Some(route) = self.mirror.route(stream_id) {
            return engine.commands.send(AgentCommand::Cancel {
                stream_id: stream_id.to_owned(),
                owner: route.controller.owner.as_generation_owner(),
                origin: CancelOrigin::UserStop,
            });
        }
        if !self.deps.run_records.journal().is_some_and(|journal| journal.summary(stream_id).is_some()) {
            return false;
        }
        engine.commands.send(AgentCommand::Cancel {
            stream_id: stream_id.to_owned(),
            owner: crate::app::owner(),
            origin: CancelOrigin::UserStop,
        })
    }

    /// The window's Stop on a paired phone's run: TS `runs:stopLocal` → `llmClient.cancel(runId,
    /// "user_stop")`, the host-authority stop of the generation itself. It is not the phone's
    /// `POST /streams/{id}/cancel`: the stream records no device cancellation, so the projection
    /// settles it `cancelled { source: "server" }` and terminal cleanup drops its pending
    /// approvals and questions. False when the run is not a live phone run.
    pub fn cancel_phone_stream(&self, stream_id: &str) -> bool {
        let (Some(route), Some(engine)) = (self.mirror.route(stream_id), self.engine()) else { return false };
        engine.commands.send(AgentCommand::Cancel {
            stream_id: stream_id.to_owned(),
            owner: route.controller.owner.as_generation_owner(),
            origin: CancelOrigin::UserStop,
        })
    }

    /// `remote:getPendingApproval(chatId)`: live phone stream approval first, falling back to
    /// `llmClient.pendingOwedTurnApproval(chatId)` (`aiden-remote-service-main.ts:1579`).
    ///
    /// Note on scopes: `PendingApproval` carries the Remote wire enum `ApprovalScope` (`Once`,
    /// `Chat`, `Always`), which intentionally has no separate `Workspace` variant — Remote phone
    /// decisions refuse `workspace` (`remote_api.rs` host-run approve) and represent workspace-wide
    /// persistent grants as `Always` (`aiden-remote-proto/src/dto/common.rs`). `Once` is filtered
    /// out to match TS `approvalForChat`. Today desktop UI receives owed-turn cards over
    /// `GenerationEventBody::Approval`; this fallback keeps the host-side `remote:getPendingApproval`
    /// parity surface complete and tested.
    pub fn pending_approval_for_chat(&self, chat_id: &str) -> Option<aiden_remote_host::streams::PendingApproval> {
        let served = lock(&self.served).clone();
        if let Some(streams) = served.as_ref().and_then(|api| api.streams.clone())
            && let Some(pending) = streams.pending_approval_for_chat(chat_id)
        {
            return Some(pending);
        }
        let now = self.deps.clock.now_ms() as f64;
        let card = aiden_chat_orchestration::owed_turn_approvals::owed_turn_card_for_chat(
            &self.deps.host_runs,
            &self.deps.owed_runs,
            now,
            chat_id,
            aiden_chat_orchestration::owed_turn_approvals::TurnPromptKind::Approval,
        )?;
        let field = |key: &str| card.payload.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let tool_name = field("toolName");
        let raw_scopes: Vec<ToolApprovalScope> = card
            .payload
            .get("scopes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| match v.as_str() {
                Some("once") => Some(ToolApprovalScope::Once),
                Some("chat") => Some(ToolApprovalScope::Chat),
                Some("workspace") => Some(ToolApprovalScope::Workspace),
                Some("always") => Some(ToolApprovalScope::Always),
                _ => None,
            })
            .collect();
        let away_scopes: Vec<ApprovalScope> =
            aiden_chat_orchestration::owed_turn_approvals::approval_scopes_away_from_owner(&tool_name, &raw_scopes)
                .into_iter()
                .filter_map(|scope| match scope {
                    ToolApprovalScope::Chat => Some(ApprovalScope::Chat),
                    ToolApprovalScope::Always => Some(ApprovalScope::Always),
                    ToolApprovalScope::Once | ToolApprovalScope::Workspace => None,
                })
                .collect();
        Some(aiden_remote_host::streams::PendingApproval {
            approval_id: card.id,
            stream_id: card.stream_id,
            chat_id: chat_id.to_owned(),
            summary: field("summary"),
            tool_call_id: field("toolCallId"),
            tool_name,
            expires_at: aiden_remote_host::host_runs::iso(card.expires_at),
            can_allow: card.can_allow,
            scopes: (!away_scopes.is_empty()).then_some(away_scopes),
            schedule: None,
            card: None,
            details: card.payload.get("details").cloned(),
            reading: card.payload.get("reading").cloned(),
        })
    }

    /// `remote:getPendingQuestion(chatId)`: live phone stream question first, falling back to
    /// `llmClient.pendingOwedTurnQuestion(chatId)` (`aiden-remote-service-main.ts:1581`).
    pub fn pending_question_for_chat(&self, chat_id: &str) -> Option<aiden_remote_host::streams::PendingQuestion> {
        let served = lock(&self.served).clone();
        if let Some(streams) = served.as_ref().and_then(|api| api.streams.clone())
            && let Some(pending) = streams.pending_question_for_chat(chat_id)
        {
            return Some(pending);
        }
        let now = self.deps.clock.now_ms() as f64;
        let card = aiden_chat_orchestration::owed_turn_approvals::owed_turn_card_for_chat(
            &self.deps.host_runs,
            &self.deps.owed_runs,
            now,
            chat_id,
            aiden_chat_orchestration::owed_turn_approvals::TurnPromptKind::Question,
        )?;
        let questions = card
            .payload
            .get("questions")
            .and_then(aiden_composer_core::ask_user_question::parse_ask_user_questions)
            .unwrap_or_default();
        Some(aiden_remote_host::streams::PendingQuestion {
            prompt_id: card.id,
            stream_id: card.stream_id,
            chat_id: chat_id.to_owned(),
            tool_call_id: card.payload.get("toolCallId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            questions,
            expires_at: aiden_remote_host::host_runs::iso(card.expires_at),
        })
    }

    /// `remote:respondQuestionFromHost(chatId, promptId, response)`: live phone stream first,
    /// falling back to `llmClient.answerOwedTurnQuestion` (`aiden-remote-service-main.ts:1583`).
    pub fn respond_question_from_host(&self, chat_id: &str, prompt_id: &str, response: &Value) -> bool {
        self.answer_phone_question(chat_id, prompt_id, response) == AskOutcome::Answered
            || self.answer_owed_turn_question(chat_id, prompt_id, response)
    }

    /// Answers a phone turn's question with this computer's authority.
    fn answer_phone_question(&self, chat_id: &str, prompt_id: &str, response: &Value) -> AskOutcome {
        let streams = lock(&self.served).as_ref().and_then(|api| api.streams.clone());
        streams.map_or(AskOutcome::Rejected, |streams| {
            self.deps.extensions.answer_as_host(&streams, chat_id, prompt_id, response)
        })
    }

    /// Whether `approval_id` belongs to a run tracked in `owed_runs` (no owning window).
    fn is_owed_turn_approval(&self, approval_id: &str) -> bool {
        self.deps.owed_runs.owns_prompt(&self.deps.host_runs, approval_id)
    }

    /// Whether `prompt_id` is a question belonging to a run tracked in `owed_runs` (no owning window).
    fn is_owed_turn_question(&self, prompt_id: &str) -> bool {
        self.deps.owed_runs.owns_prompt(&self.deps.host_runs, prompt_id)
    }

    /// `llmClient.answerOwedTurnQuestion`: verifies `has_owed_turn_question` (matching chat and
    /// unexpired) before answering the questionnaire with host authority.
    fn answer_owed_turn_question(&self, chat_id: &str, prompt_id: &str, response: &Value) -> bool {
        if !aiden_chat_orchestration::owed_turn_approvals::has_owed_turn_question(
            &self.deps.host_runs,
            &self.deps.owed_runs,
            self.deps.clock.now_ms() as f64,
            chat_id,
            prompt_id,
        ) {
            return false;
        }
        let answered =
            self.window_questions.get().is_some_and(|answer| answer(prompt_id, response) == AskOutcome::Answered);
        if answered {
            self.deps.run_records.question_resolved(prompt_id, "answered");
            self.deps.ui.try_send(UiEvent::App(AppEvent::PendingAttentionChanged));
        }
        answered
    }

    /// `remote:respondApprovalFromHost(chatId, approvalId, decision, scope?)`: answers a
    /// paired-phone stream's pending approval through [`StreamService::respond_approval_from_host`],
    /// enforcing TS's chat-id match, expiry check, and scope narrowing. When the stream service has
    /// no such approval, `llmClient.decideOwedTurnApproval` answers a card of a turn the desktop
    /// started for this chat (an owed/resumed turn has no stream of its own).
    pub fn respond_approval_from_host(
        &self,
        chat_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        scope: Option<ApprovalScope>,
    ) -> bool {
        let served = lock(&self.served).clone();
        if let Some(streams) = served.as_ref().and_then(|api| api.streams.clone())
            && streams.respond_approval_from_host(chat_id, approval_id, decision, scope)
        {
            return true;
        }
        self.decide_owed_turn_approval(chat_id, approval_id, decision, scope)
    }

    /// `llmClient.decideOwedTurnApproval`: the host-authority answer for the card of an owed turn
    /// (no window or stream of its own). TS's checks first: the card must be an owed turn's, still
    /// waiting in this chat, inside the card's lifetime, and Allow is refused for the tools only
    /// the owning window may allow. Rust's owed turn runs its gate under the window's owner
    /// (`DesktopGenerationStart` sends `owner()`), so the decision is sent under that owner.
    /// `approvals.decideAsHost`: a paired controller's decision on the window's own run (one-shot:
    /// `false` when the window, a phone or another controller already answered).
    fn approve_window_run_as_host(
        &self,
        chat_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        scope: Option<ApprovalScope>,
    ) -> bool {
        // Defense in depth: owed-turn approvals must never bypass `decide_owed_turn_approval`.
        if self.is_owed_turn_approval(approval_id) {
            return false;
        }
        if let Some(run_id) = self.deps.host_runs.run_for_prompt(approval_id)
            && self.deps.host_runs.summary(&run_id).is_some_and(|summary| summary.chat_id != chat_id)
        {
            return false;
        }
        let resolution = if decision == ApprovalDecision::Allow { "allow" } else { "deny" };
        let decision = match decision {
            ApprovalDecision::Allow => RunDecision::Allow { scope: run_scope(scope) },
            ApprovalDecision::Deny => RunDecision::Deny,
        };
        // A helper's card is answered only for the chat whose run asked it.
        if self.deps.host_runs.run_for_prompt(approval_id).is_some()
            && self.deps.answer_helper_card(approval_id, decision, resolution)
        {
            return true;
        }
        let Some(engine) = self.engine() else { return false };
        let settled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&settled);
        engine.service.handle(AgentCommand::Approve {
            approval_id: approval_id.to_owned(),
            owner: crate::app::owner(),
            decision,
            reply: Box::new(move |outcome| flag.store(outcome, std::sync::atomic::Ordering::SeqCst)),
        });
        let settled = settled.load(std::sync::atomic::Ordering::SeqCst);
        if settled {
            self.deps.run_records.approval_resolved(approval_id, resolution);
            self.deps.ui.try_send(UiEvent::App(AppEvent::PendingAttentionChanged));
        }
        settled
    }

    fn decide_owed_turn_approval(
        &self,
        chat_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        scope: Option<ApprovalScope>,
    ) -> bool {
        let Some(engine) = self.engine() else { return false };
        let allow = decision == ApprovalDecision::Allow;
        let resolution = if allow { "allow" } else { "deny" };
        if !aiden_chat_orchestration::owed_turn_approvals::can_decide_owed_turn_approval(
            &self.deps.host_runs,
            &self.deps.owed_runs,
            self.deps.clock.now_ms() as f64,
            chat_id,
            approval_id,
            allow,
        ) {
            return false;
        }
        let decision = match decision {
            ApprovalDecision::Allow => RunDecision::Allow { scope: run_scope(scope) },
            ApprovalDecision::Deny => RunDecision::Deny,
        };
        if self.deps.answer_helper_card(approval_id, decision, resolution) {
            return true;
        }
        let settled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&settled);
        engine.service.handle(AgentCommand::Approve {
            approval_id: approval_id.to_owned(),
            owner: crate::app::owner(),
            decision,
            reply: Box::new(move |outcome| flag.store(outcome, std::sync::atomic::Ordering::SeqCst)),
        });
        let settled = settled.load(std::sync::atomic::Ordering::SeqCst);
        if settled {
            // `recordRunAttentionResolved`: the card is answered; the Inbox row goes.
            self.deps.run_records.approval_resolved(approval_id, resolution);
            self.deps.ui.try_send(UiEvent::App(AppEvent::PendingAttentionChanged));
        }
        settled
    }

    /// Connects the started generation service (the one the window sends through).
    pub fn attach(&self, commands: CommandSender, service: GenerationService, admission: ChatTurnAdmission) {
        self.mirror.set_service(service.clone());
        *lock(&self.engine) = Some(TurnEngine { commands, service, admission });
    }

    /// Lets go of the generation service, whose sink reaches this runtime's mirror
    /// (`crate::quit`).
    pub(crate) fn detach(&self) {
        self.mirror.service.clear();
        let engine = lock(&self.engine).take();
        drop(engine);
        let hooks = std::mem::take(&mut *lock(&self.host_feed_hooks));
        for stop in hooks {
            stop();
        }
    }

    fn engine(&self) -> Option<TurnEngine> {
        lock(&self.engine).clone()
    }

    /// `AidenRemoteWorkspaceApi` for one Remote instance: the API built once per instance and
    /// shared across listener restarts (`memoizeAidenRemoteWorkspaceApi`).
    pub fn workspace_api(self: &Arc<Self>, registry: Arc<StateRegistry>) -> WorkspaceApiBuilder {
        let runtime = Arc::clone(self);
        memoize_workspace_api(Arc::new(move |_instance_id| {
            let runtime = Arc::clone(&runtime);
            let registry = Arc::clone(&registry);
            Box::pin(async move { runtime.build(&registry).await })
        }))
    }

    /// The API the router serves: chats, streams, workspaces, models and usage.
    pub async fn build(self: &Arc<Self>, registry: &Arc<StateRegistry>) -> Result<RemoteApi, String> {
        if self.engine().is_none() {
            return Err("Aiden is still starting.".to_owned());
        }
        // A phone may create the profile's first chat: the desktop creates `chats/` on its own
        // first send, so serving a write-capable API creates it here, owner-only.
        aiden_fs::ensure_private_directory(
            &self.deps.user_data.join("chats"),
            aiden_fs::Existing::Harden,
            &self.deps.home,
            &self.deps.user_data,
        )
        .map_err(|error| error.to_string())?;
        let workspaces = Arc::new(Workspaces { stores: self.deps.stores.clone() });
        let models: Arc<dyn ModelsPort> = Arc::new(remote_models(&self.deps));
        let turns: Arc<dyn TurnRunner> = Arc::new(DesktopRemoteTurns {
            deps: self.deps.clone(),
            mirror: Arc::clone(&self.mirror),
            engine: Arc::clone(&self.engine),
        });
        let now = {
            let clock = Arc::clone(&self.deps.clock);
            Arc::new(move || clock.now_ms()) as Arc<dyn Fn() -> i64 + Send + Sync>
        };
        let cancel = {
            let turns = Arc::clone(&turns);
            Arc::new(move |stream_id: &str, owner: &str| turns.cancel(stream_id, owner))
                as Arc<dyn Fn(&str, &str) -> bool + Send + Sync>
        };
        let approve = {
            let turns = Arc::clone(&turns);
            Arc::new(move |approval_id: &str, decision: ApprovalDecision, owner: &str, scope: Option<ApprovalScope>| {
                turns.approve(approval_id, decision, owner, scope)
            }) as Arc<dyn Fn(&str, ApprovalDecision, &str, Option<ApprovalScope>) -> bool + Send + Sync>
        };
        let mut stream_options = StreamOptions::new(now.clone(), cancel, approve);
        // `POST /streams/{id}/inputs`: a phone's steer or queued follow-up, admitted by the same
        // generation service the window's composer uses.
        stream_options.submit_input = Some({
            let engine = Arc::clone(&self.engine);
            aiden_remote_server::turn_input::submit_input(Arc::new(move || {
                lock(&engine).as_ref().map(|engine| engine.service.clone())
            }))
        });
        // A background helper's card waits for the helper, not for the phone's turn it is shown with.
        stream_options.outlives_stream = Some({
            let cards = Arc::clone(&self.deps.helper_cards);
            Arc::new(move |approval_id: &str| cards.outlives_turn(approval_id))
        });
        // `POST /questions/{id}/respond`: settles a phone turn's `ask_user_question` prompt.
        stream_options.respond_question = Some({
            let extensions = Arc::clone(&self.deps.extensions);
            Arc::new(move |prompt_id, response, owner| extensions.respond_question(prompt_id, response, owner))
        });
        let operations = self.deps.operations.open().map_err(|error| error.to_string())?;
        stream_options.on_persistence_error = Some(Arc::new(|error| {
            eprintln!("aiden: Could not persist the remote stream journal. {error}");
        }));
        // The saved streams, minus what unpaired devices ran; one that was still running reads as
        // interrupted.
        let journal = StreamJournal::new(DESKTOP_JOURNAL_FILE, self.deps.user_data.clone());
        stream_options.restore_from(journal, registry, &operations).await.map_err(|error| error.to_string())?;
        let streams = StreamService::new(stream_options).map_err(|error| error.to_string())?;
        let uuid = {
            let ids = Arc::clone(&self.deps.ids);
            Arc::new(move || ids.uuid()) as Arc<dyn Fn() -> String + Send + Sync>
        };
        let on_deleted: aiden_remote_server::chat_deletion::OnChatDeleted = {
            let (sessions, effects, ui) =
                (Arc::clone(&self.deps.sessions), Arc::clone(&self.deps.effects), self.deps.ui.clone());
            let (helpers, runtime) = (Arc::clone(&self.deps.helpers), tokio::runtime::Handle::current());
            Arc::new(move |chat_id: &str| {
                // Before the phone hears that the chat is gone: what a helper asked is refused by then.
                if !runtime.block_on(helpers.stop_chat_helpers(chat_id)) {
                    eprintln!("aiden: a helper of a deleted chat did not stop in time");
                }
                if let Err(error) = effects.delete_chat(chat_id) {
                    eprintln!("aiden: could not delete the chat's tool effects: {error}");
                }
                if let Err(error) = sessions.delete_chat(chat_id) {
                    eprintln!("aiden: could not delete the chat's journal: {error}");
                }
                ui.try_send(UiEvent::App(AppEvent::RemoteChatDeleted { chat_id: chat_id.to_owned() }));
            })
        };
        let before_delete = crate::turns::post_turn::before_remote_delete(Arc::clone(&self.deps.post_turn_settlement));
        let gated_chats = aiden_remote_server::chat_deletion::GatedChats::new(
            self.deps.chats.clone(),
            Arc::clone(&self.deps.deletion),
            on_deleted,
        )
        .with_guard(Arc::clone(&self.deps.chat_delete_guard))
        .with_before_delete(before_delete);
        let mut service = ChatService::new(ChatServiceDeps {
            store: Arc::new(gated_chats),
            streams: streams.clone(),
            models: models.clone(),
            turns: turns.clone(),
            now: now.clone(),
            random: Arc::clone(&self.deps.random),
            uuid,
        })
        .map_err(|error| error.to_string())?;
        service = service.with_attachments((*self.deps.attachments).clone());
        service = service.with_summary_sources(SummarySources {
            // `chatTitleService.isFirstTurnPending`: the phone shows the title as still coming.
            title_pending: {
                let titles = Arc::clone(&self.deps.titles);
                Arc::new(move |chat_id: &str| titles.get().is_some_and(|t| t.is_first_turn_pending(chat_id)))
            },
            // `chatActivityRegistry.snapshot()`: every live run on this host (window, phone or
            // headless), with the chats waiting on an approval or an answer.
            active: run_chats(&self.deps.host_runs, |state| !state.is_terminal()),
            approvals: run_chats(&self.deps.host_runs, |state| state == HostRunState::NeedsApproval),
            inputs: run_chats(&self.deps.host_runs, |state| state == HostRunState::NeedsInput),
            // Revision 52: `runTimes: (chatId) => liveRunAttention(chatId, hostRunRegistry)`.
            run_times: {
                let runs = Arc::clone(&self.deps.host_runs);
                Arc::new(move |chat_id: &str| {
                    aiden_chat_orchestration::pending_attention::live_run_attention(chat_id, &runs).map(|attention| {
                        aiden_remote_host::chats::RunTimes {
                            attention_since: attention.attention_since,
                            run_started_at: attention.run_started_at,
                        }
                    })
                })
            },
            markers: Some(Arc::new(self.deps.inbox.clone())),
            triage: Some(Arc::new(self.deps.inbox.clone())),
        });
        if let Some(bots) = &self.deps.chat_bots {
            service = service.with_bots(bots.clone());
        }
        if let Some(skills) = &self.deps.skills {
            service = service.with_skills(phone_chats::chat_skills(&self.deps, skills, Arc::clone(registry)));
        }
        // `deviceSupportsQuestionPrompts`: a live device that negotiated `questions:respond`
        // gets the turn's `ask_user_question` prompts; any other has the call refused.
        service = service
            .with_question_prompts(device_question_prompts(Arc::clone(registry)))
            .with_forks(desktop_forks(&self.deps, Arc::clone(&turns), workspaces.clone()));
        // Revision 64: a phone hears why a chat's folder is gone before its turn is stored, and a
        // device that negotiated Continue in a new chat may continue the chat elsewhere.
        service = service
            .with_workspace_folder_refusal(desktop_workspace_folder_refusal(
                workspaces.clone(),
                aiden_remote_server::chats::WorkspaceFolderRefusalHost::Mac,
            ))
            .with_continue_in_new_chat(phone_chats::continue_in_new_chat(Arc::clone(registry)))
            .with_context_pressure(desktop_context_pressure(&self.deps))
            .with_device_is_outside_app(desktop_device_is_outside_app(Arc::clone(registry)))
            .with_analytics(desktop_chat_analytics(Arc::clone(registry), workspaces.clone()))
            // `chat:new-worktree`: a phone's first message in a Git workspace can start in a new
            // managed worktree, through the window's own first-message coordinator.
            .with_new_worktrees(desktop_new_worktrees(&self.deps))
            .with_no_workspace(phone_chats::no_workspace(&self.deps))
            .with_agent_slider(phone_chats::agent_slider(Arc::clone(registry), remote_models(&self.deps)));
        service = media::with_media(service.with_operations(&operations), &self.deps);
        let chats = Arc::new(service);
        let quitting = streams.clone();
        let usage: Arc<dyn UsageSource> = Arc::new(DesktopUsage { usage: Arc::clone(&self.deps.usage) });
        let api = RemoteApi {
            chats: Some(chats),
            streams: Some(streams),
            workspaces: Some(workspaces),
            models: Some(models),
            usage: Some(usage),
            settle: Some(Arc::new(move || quitting.save_before_stop())),
        };
        *lock(&self.served) = Some(api.clone());
        Ok(api)
    }
}

/// The generation sink: the window's coalescing sink plus the phone streams.
pub struct DesktopGenerationSink {
    ui: Arc<dyn GenerationSink>,
    mirror: Arc<DesktopRemoteMirror>,
}

impl DesktopGenerationSink {
    /// Wraps the window's sink with the phone mirror.
    pub fn new(ui: Arc<dyn GenerationSink>, mirror: Arc<DesktopRemoteMirror>) -> Self {
        Self { ui, mirror }
    }
}

impl GenerationSink for DesktopGenerationSink {
    fn emit(&self, event: GenerationEvent) {
        self.mirror.publish_generation(&event);
        self.ui.emit(event);
    }
}

/// `GET /models`: the same projection `aiden serve` serves, over the desktop's providers and
/// `settings.json` (`settings.json` keeps the settings object under `settings`).
/// The chats whose live host run is in a state `keep` accepts.
fn run_chats(runs: &Arc<HostRunRegistry>, keep: fn(HostRunState) -> bool) -> aiden_remote_server::chats::ChatIdSet {
    let runs = Arc::clone(runs);
    Arc::new(move || runs.list().into_iter().filter(|run| keep(run.state)).map(|run| run.chat_id).collect())
}

fn remote_models(deps: &DesktopRemoteDeps) -> RemoteModels {
    let providers = deps.providers.clone();
    let stores = Arc::clone(&deps.stores);
    RemoteModels::new(
        Arc::new(move || providers.all()),
        Arc::new(move || {
            let document = stores.settings.load().ok();
            let mut settings = document.and_then(|document| document.get("settings").cloned()).unwrap_or(Value::Null);
            // `publicSettings`: the slider is kept in the portable `config.json`.
            if let (Some(settings), Some(slider)) =
                (settings.as_object_mut(), crate::hosts::models::agent_slider_value(&stores))
            {
                settings.insert("agentSlider", slider);
            }
            settings
        }),
    )
}

/// `workspaceFolderMissing(workspaceId)`: the workspace record's checked folder is gone, and a
/// fork may therefore continue the chat in another workspace (revision 64).
fn desktop_workspace_folder_missing(workspaces: Arc<Workspaces>) -> aiden_remote_server::chats::WorkspaceFolderMissing {
    Arc::new(move |workspace_id: &str| {
        use aiden_memory::MemoryPolicyReader as _;
        workspaces
            .workspace(workspace_id)
            .is_some_and(|record| aiden_remote_server::chats::workspace_folder_missing(&record))
    })
}

/// `workspaceFolderRefusal(workspaceId)`: the path-free sentence a phone's refused turn hears.
fn desktop_workspace_folder_refusal(
    workspaces: Arc<Workspaces>,
    host: aiden_remote_server::chats::WorkspaceFolderRefusalHost,
) -> aiden_remote_server::chats::WorkspaceFolderRefusalPort {
    Arc::new(move |workspace_id: &str| {
        use aiden_memory::MemoryPolicyReader as _;
        let refusal = workspaces
            .workspace(workspace_id)
            .and_then(|record| aiden_remote_server::chats::workspace_folder_remote_refusal(&record, host));
        Box::pin(async move { refusal })
    })
}

/// `deviceIsPeer(deviceId)` (`analyticsDeviceIsPeer`): a paired Mac or Linux desktop.
fn desktop_device_is_peer(registry: Arc<StateRegistry>) -> AsyncFlagLookup {
    use aiden_remote_host::state::document::DeviceType;
    Arc::new(move |device_id: &str| {
        let registry = Arc::clone(&registry);
        let device_id = device_id.to_owned();
        Box::pin(async move {
            registry.snapshot().await.is_ok_and(|document| {
                document.devices.iter().any(|device| {
                    device.id == device_id && matches!(device.device_type, DeviceType::Mac | DeviceType::Linux)
                })
            })
        })
    })
}

/// `deviceReportsAnalytics(deviceId)` (`audienceReportsAnalytics`): an outside MCP app and a lead
/// chat are never product analytics.
fn desktop_device_is_outside_app(registry: Arc<StateRegistry>) -> AsyncFlagLookup {
    use aiden_remote_host::state::document::DeviceType;
    Arc::new(move |device_id: &str| {
        let registry = Arc::clone(&registry);
        let device_id = device_id.to_owned();
        Box::pin(async move {
            registry.snapshot().await.is_ok_and(|document| {
                document
                    .devices
                    .iter()
                    .find(|device| device.id == device_id)
                    .is_some_and(|device| device.device_type == DeviceType::Agent)
            })
        })
    })
}

fn desktop_device_reports_analytics(registry: Arc<StateRegistry>) -> AsyncFlagLookup {
    use aiden_remote_host::state::document::DeviceType;
    Arc::new(move |device_id: &str| {
        let registry = Arc::clone(&registry);
        let device_id = device_id.to_owned();
        Box::pin(async move {
            if device_id.starts_with("chat:") {
                return false;
            }
            registry.snapshot().await.is_ok_and(|document| {
                document
                    .devices
                    .iter()
                    .find(|device| device.id == device_id)
                    .is_some_and(|device| device.device_type != DeviceType::Agent)
            })
        })
    })
}

/// `isFolderWorkspace(workspaceId)`: a real workspace folder, not a No workspace chat.
fn desktop_is_folder_workspace(workspaces: Arc<Workspaces>) -> AsyncFlagLookup {
    Arc::new(move |workspace_id: &str| {
        use aiden_memory::MemoryPolicyReader as _;
        let answer = workspaces
            .workspace(workspace_id)
            .is_some_and(|record| record.get("noWorkspace").and_then(Value::as_bool) != Some(true));
        Box::pin(async move { answer })
    })
}

/// `chat_message_sent` through the analytics registry: registry events only, fixed props.
fn desktop_chat_analytics(registry: Arc<StateRegistry>, workspaces: Arc<Workspaces>) -> ChatAnalytics {
    ChatAnalytics {
        device_reports: Some(desktop_device_reports_analytics(Arc::clone(&registry))),
        device_is_peer: Some(desktop_device_is_peer(registry)),
        is_folder_workspace: Some(desktop_is_folder_workspace(workspaces)),
        sink: Some(Arc::new(|facts: SentMessageFacts| {
            aiden_analytics::feature_reports::report_chat_message_sent(
                aiden_analytics::feature_reports::ChatMessageSent {
                    provider_id: facts.provider_id,
                    model: facts.model,
                    thinking_level: facts.thinking_level,
                    origin: aiden_analytics::feature_reports::MessageOrigin::Known(facts.origin.as_str()),
                    in_workspace: Box::new(move || facts.in_workspace),
                    agent_slider: None,
                },
            );
        })),
        skill: Some(Arc::new(SkillReports)),
    }
}

/// A paired device's skill turn is counted like one sent from this window (`reportSkillUsed`).
struct SkillReports;

impl aiden_skills::invocation::SkillAnalytics for SkillReports {
    fn report_skill_used(&self, event: &aiden_skills::invocation::SkillUsedEvent) {
        let props = crate::turns::skills::skill_used_props(event);
        aiden_analytics::report::report_analytics_event("skill_used", Some(&props));
    }
}

/// `contextPressure(chatId, selection)` (`chat-context-pressure-v1`, revision 41): the same
/// next-request projection the composer meter reads, priced for a device-picked model. The chat's
/// Pi journal is the source when it is open in this process; otherwise the visible history is
/// seeded and the projection is flagged `estimated`, exactly as an ambient read does.
fn desktop_context_pressure(deps: &DesktopRemoteDeps) -> ContextPressureSource {
    let chats = Arc::clone(&deps.chats);
    let sessions = Arc::clone(&deps.sessions);
    let providers = deps.providers.clone();
    let stores = Arc::clone(&deps.stores);
    let clock = Arc::clone(&deps.clock);
    let project: ContextPressureProject = Arc::new(move |chat_id: &str, selection: Option<(String, String)>| {
        let chats = Arc::clone(&chats);
        let sessions = Arc::clone(&sessions);
        let providers = providers.clone();
        let stores = Arc::clone(&stores);
        let chat_id = chat_id.to_owned();
        let now = clock.now_ms();
        Box::pin(async move {
            let compaction = crate::turns::context_lifecycle::turn_compaction_preferences(&stores);
            chat_context_pressure(&chats, &sessions, &providers, &compaction, &chat_id, selection, now)
        })
    });
    ContextPressureSource { project }
}

/// One `GET /chats/{id}/context` projection: `None` when the chat or its model cannot be read.
fn chat_context_pressure(
    chats: &Arc<ChatStore>,
    sessions: &Arc<Sessions>,
    providers: &ProviderBook,
    compaction: &aiden_chat_orchestration::turn_compaction::TurnCompactionPreferences,
    chat_id: &str,
    selection: Option<(String, String)>,
    now_ms: i64,
) -> Option<aiden_json::Object> {
    let chat = chats.get(chat_id).ok().flatten()?;
    let meta_get =
        |key: &str| chat.get(key).and_then(Value::as_str).filter(|value| !value.is_empty()).map(str::to_owned);
    let (provider_id, model_id) = match selection {
        Some((provider_id, model_id)) => (provider_id, model_id),
        None => (meta_get("providerId")?, meta_get("model")?),
    };
    let (model, _) = aiden_chat_orchestration::ModelCatalog::resolve(providers, &provider_id, &model_id)?;
    if !model.context_window.is_finite() || model.context_window <= 0.0 {
        return None;
    }
    let messages = sessions.context_messages(chat_id).unwrap_or_else(|_| {
        chat.get("messages")
            .and_then(Value::as_array)
            .map(|messages| {
                messages
                    .iter()
                    .filter_map(|message| {
                        let role = message.get("role").and_then(Value::as_str)?;
                        let text = message.get("content").and_then(Value::as_str).unwrap_or_default();
                        let at = message.get("createdAt").and_then(Value::as_f64).unwrap_or(0.0);
                        aiden_chat_orchestration::history::seed_message(role, text, at)
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    let options = aiden_chat_orchestration::generation::GenerationContextOptions {
        context_window: model.context_window,
        provider_id: Some(provider_id),
        model_id: Some(model_id),
        retains_system_updates: aiden_chat_orchestration::generation::model_retains_system_updates(&model),
        compaction_reserve_tokens: compaction.input_reserve_tokens(&model),
        ..aiden_chat_orchestration::generation::GenerationContextOptions::default()
    };
    let pressure =
        aiden_chat_orchestration::generation::project_chat_context_pressure(&messages, &options, now_ms as f64);
    match aiden_json::to_value(&pressure) {
        Ok(Value::Object(object)) => Some(object),
        _ => None,
    }
}

/// `deviceSupportsQuestionPrompts`: a live device that negotiated `questions:respond`.
fn device_question_prompts(registry: Arc<StateRegistry>) -> aiden_remote_server::chats::SkillGrantLookup {
    Arc::new(move |device_id: &str| {
        let registry = Arc::clone(&registry);
        let device_id = device_id.to_owned();
        Box::pin(async move {
            registry.device_has_capability(&device_id, aiden_remote_proto::Capability::QuestionsRespond).await
        })
    })
}

/// `chat-fork-v1` over the desktop's chat store (as `aiden serve`'s `server_forks`): the store
/// copies the visible history through the cut, a chat with an admitted or running turn is busy,
/// and the source's workspace must still be in the catalog. The fork keeps the source's Pi
/// journal through the cut, so its first turn reuses the frozen chat head and the prompt cache.
fn desktop_forks(
    deps: &DesktopRemoteDeps,
    turns: Arc<dyn TurnRunner>,
    workspaces: Arc<Workspaces>,
) -> aiden_remote_server::chats::ForkDeps {
    use aiden_remote_host::ports::WorkspacesPort as _;
    let (store, deletion) = (Arc::clone(&deps.chats), Arc::clone(&deps.deletion));
    let fork_summaries = deps.fork_summaries.get();
    let staged = crate::turns::recovery::StagedArtifacts {
        images: Arc::clone(&deps.display_image_artifacts),
        html: Arc::clone(deps.window_extensions.generative_ui_artifacts()),
        settlement: Arc::clone(&deps.post_turn_settlement),
        chats: Arc::clone(&deps.chats),
    };
    let mutations = Arc::clone(&deps.workspace_mutations);
    let mut forks = aiden_remote_server::chats::StoreForks::new(
        store,
        Arc::new(move |chat_id: &str| !deletion.is_deleting(chat_id) && !turns.is_busy(chat_id)),
        {
            let workspaces = Arc::clone(&workspaces);
            Arc::new(move |workspace_id: &str| matches!(workspaces.get(workspace_id), Ok(Some(_))))
        },
    )
    // Revision 64: a fork may continue a chat whose folder is gone in another workspace.
    .with_continue(desktop_workspace_folder_missing(Arc::clone(&workspaces)))
    .with_no_workspace(phone_chats::no_workspace(deps))
    .with_blocked_reason(Arc::new(move |chat_id: &str| worktrees::waiting(|| staged.copy_refusal(chat_id))));
    // A host without persistent journals (tests) keeps the visible-history rebuild.
    if let Some(store) = deps.sessions.pi_store() {
        forks = forks.with_journal(Arc::new(aiden_chat_orchestration::fork_journal::StoreForkJournal::new(store)));
    }
    if let Some(summaries) = fork_summaries.clone() {
        forks = forks.with_summaries(Arc::new(move |chat_id: &str| drop(summaries.run(chat_id))));
    }
    aiden_remote_server::chats::ForkDeps {
        service: Arc::new(forks),
        admit_workspace: Arc::new(move |workspace_id: &str| {
            aiden_remote_server::chats::WorkspaceAdmission::at(&mutations, workspace_id)
        }),
        summaries: fork_summaries
            .map(|summaries| Arc::new(summaries) as Arc<dyn aiden_remote_server::chats::ForkSummaryActions>),
    }
}

/// `GET /usage?range=`: the desktop's `usage.json`, read the way `aiden serve` reads its own.
struct DesktopUsage {
    usage: Arc<UsageStore>,
}

impl UsageSource for DesktopUsage {
    fn summary(&self, range: &str) -> aiden_remote_host::HostResult<Value> {
        usage_read(&self.usage, Some(range)).map_err(HostError::msg)
    }
}

fn run_scope(scope: Option<ApprovalScope>) -> ToolApprovalScope {
    match scope {
        Some(ApprovalScope::Chat) => ToolApprovalScope::Chat,
        Some(ApprovalScope::Always) => ToolApprovalScope::Always,
        _ => ToolApprovalScope::Once,
    }
}

/// The [`TurnRunner`] a phone's turn is admitted through: the desktop's own admission and
/// generation service.
struct DesktopRemoteTurns {
    deps: DesktopRemoteDeps,
    mirror: Arc<DesktopRemoteMirror>,
    engine: Arc<Mutex<Option<TurnEngine>>>,
}

impl DesktopRemoteTurns {
    fn engine(&self) -> Option<TurnEngine> {
        lock(&self.engine).clone()
    }

    /// Binds the chat's workspace folder for the prompt and the coding tools, and records the
    /// saved history for Skills-off projection. The turn's prompt-time
    /// `syncChatMessagesToPiSession` journals that same history (the user message the chat service
    /// just saved is the turn's own input, not history).
    fn prepare(&self, chat_id: &str, workspaces: &Workspaces) -> String {
        let deps = &self.deps;
        let Ok(Some(chat)) = deps.chats.get(chat_id) else { return String::new() };
        let workspace_id = chat.get("workspaceId").and_then(Value::as_str).unwrap_or_default().to_owned();
        let folder = if workspace_id.is_empty() { None } else { workspaces.folder(&workspace_id) };
        crate::turns::bind_chat_folder(
            &deps.tool_folders,
            &deps.chat_workspaces,
            chat_id,
            folder.map(|folder| (workspace_id.clone(), folder)),
        );
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        // The just-saved user message is this turn's own input, not history.
        let history = &messages[..messages.len().saturating_sub(1)];
        // `projectVisibleHistoryWithoutSkills` reads the visible history when Skills are off; the
        // window records it on its own sends, so a phone turn records it too. The prompt-time
        // `syncChatMessagesToPiSession` journals the same history, so no separate seed is needed.
        deps.sessions.record_visible_history(chat_id, history);
        workspace_id
    }
}

/// The desktop's half of the shared phone-turn start (`aiden_remote_server::turn_start`): the
/// route its generation sink mirrors through, and the open window following the run.
impl RemoteTurnRoutes for DesktopRemoteTurns {
    fn prepare(&self, chat_id: &str) -> String {
        let workspaces = Workspaces { stores: self.deps.stores.clone() };
        DesktopRemoteTurns::prepare(self, chat_id, &workspaces)
    }

    fn register(&self, start: &TurnStart, controller: Arc<RemoteGenerationOwnerController>) {
        // The route comes first: whoever finds the run in a journal can tell whose it is.
        self.mirror.insert_route(
            start.stream_id.clone(),
            Route {
                controller,
                chat_id: start.chat_id.clone(),
                turn_id: start.turn_id.clone(),
                model: start.model_id.clone(),
            },
        );
        // `recordRunBegin(registry, streamId, chatId, owner)` with a remote owner.
        self.deps.run_records.begin(&start.stream_id, &start.chat_id, RunRecordOrigin::Remote);
        self.deps.progress_events.begin(&start.chat_id, &start.stream_id);
        self.deps.helpers.register_turn(&start.chat_id, &start.stream_id, &start.provider_id, &start.model_id);
        // The open window follows the phone's run live (its saved message shows at once).
        self.deps.ui.try_send(UiEvent::App(AppEvent::RemoteTurnStarted {
            chat_id: start.chat_id.clone(),
            stream_id: start.stream_id.clone(),
            provider_id: start.provider_id.clone(),
            model: start.model_id.clone(),
        }));
        self.deps.helper_cards.run_began(&start.chat_id);
    }

    fn forget(&self, stream_id: &str) {
        self.deps.run_records.settle(stream_id);
        self.mirror.remove_route(stream_id);
    }

    fn start_failed(&self, chat_id: &str, stream_id: &str) {
        // The live run the window started following goes; a written failure shows.
        self.deps.ui.try_send(UiEvent::App(AppEvent::RemoteChatChanged {
            chat_id: chat_id.to_owned(),
            stream_id: Some(stream_id.to_owned()),
        }));
    }
}

impl TurnRunner for DesktopRemoteTurns {
    /// TS `isChatBusy`: an admitted append lease is busy as well as a registered generation.
    fn is_busy(&self, chat_id: &str) -> bool {
        let Some(engine) = self.engine() else { return false };
        engine.admission.is_admitted(chat_id) || engine.service.is_busy(chat_id)
    }

    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async move {
            let Some(engine) = self.engine() else {
                return Err(TurnRefusal::Failed("Aiden could not start this turn.".to_owned()));
            };
            let deps = &self.deps;
            let engine = RemoteTurnEngine {
                admission: &engine.admission,
                service: &engine.service,
                commands: &engine.commands,
                store: &deps.chats,
                clock: &deps.clock,
                extensions: Some(&deps.extensions),
                log: Arc::new(|_error| {}),
                titles: deps.titles.get(),
            };
            start_remote_turn(engine, self, start).await
        })
    }

    fn cancel(&self, stream_id: &str, owner_document_id: &str) -> bool {
        let Some(engine) = self.engine() else { return false };
        let route = self.mirror.route(stream_id);
        let released_lease = route
            .as_ref()
            .is_some_and(|route| engine.admission.release_matching(&route.chat_id, &route.turn_id, owner_document_id));
        if route.is_none() {
            return released_lease;
        }
        engine.commands.send(AgentCommand::Cancel {
            stream_id: stream_id.to_owned(),
            owner: GenerationOwner { kind: GenerationOwnerKind::Remote, id: owner_document_id.to_owned() },
            origin: CancelOrigin::UserStop,
        }) || released_lease
    }

    fn approve(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
        owner_document_id: &str,
        scope: Option<ApprovalScope>,
    ) -> bool {
        let Some(engine) = self.engine() else { return false };
        let resolution = if decision == ApprovalDecision::Allow { "allow" } else { "deny" };
        let decision = match decision {
            ApprovalDecision::Allow => RunDecision::Allow { scope: run_scope(scope) },
            ApprovalDecision::Deny => RunDecision::Deny,
        };
        // The phone's stream service already matched the card to one of this phone's own runs.
        if self.deps.answer_helper_card(approval_id, decision, resolution) {
            return true;
        }
        let sent = engine.commands.send(AgentCommand::Approve {
            approval_id: approval_id.to_owned(),
            owner: GenerationOwner { kind: GenerationOwnerKind::Remote, id: owner_document_id.to_owned() },
            decision,
            reply: Box::new(|_| {}),
        });
        if sent {
            // `recordRunAttentionResolved`: the phone answered; the Inbox row goes.
            self.deps.run_records.approval_resolved(approval_id, resolution);
            self.deps.ui.try_send(UiEvent::App(AppEvent::PendingAttentionChanged));
        }
        sent
    }
}

/// `answerQuestionnaireAsHost(promptId, response)` for the window's own runs.
pub type WindowQuestionAnswer = Arc<dyn Fn(&str, &Value) -> AskOutcome + Send + Sync>;

/// The desktop's `createAidenRemoteNewWorktrees` dependencies (TS `aiden-remote-service-main.ts`):
/// `getWorkspace`/`listWorkspaces` from `config.json`, `branches` from Git, and `ensure`/`record`
/// through the window's first-message coordinator and its ledger.
struct DesktopNewWorktreeDeps {
    stores: Arc<aiden_config::PortableConfigStores>,
    git: Arc<aiden_git::GitService>,
    user_data: PathBuf,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
}

impl aiden_worktrees::RemoteNewWorktreeDependencies for DesktopNewWorktreeDeps {
    type Owner = ();

    fn get_workspace(&self, workspace_id: &str) -> Option<aiden_worktrees::RemoteWorktreeWorkspace> {
        let workspace = self.stores.get_workspace(workspace_id).ok().flatten()?;
        aiden_worktrees::RemoteWorktreeWorkspace::from_value(&workspace)
    }

    fn branches(&self, folder_path: &str) -> Result<aiden_git::GitBranches, String> {
        self.git.branches(std::path::Path::new(folder_path), None).map_err(|error| error.message)
    }

    fn ensure(
        &self,
        request: &aiden_worktrees::FirstMessageWorktreeRequest,
        seed: &str,
        _owner: &(),
    ) -> Result<aiden_worktrees::FirstMessageWorktreeInfo, aiden_worktrees::RemoteNewWorktreeEnsureError> {
        crate::worktree_send::ensure_remote_first_message_worktree(
            self.stores.clone(),
            Arc::clone(&self.git),
            self.user_data.clone(),
            Arc::clone(&self.ids),
            Arc::clone(&self.clock),
            request,
            seed,
        )
        .map_err(|failure| (*failure).into())
    }

    fn owner(&self, _device_id: &str) {}

    fn record(&self, key: &str) -> Option<aiden_worktrees::FirstMessageWorktreeRecord> {
        crate::worktree_send::first_message_worktree_record(&self.user_data, Arc::clone(&self.clock), key)
    }

    fn list_workspaces(&self) -> Option<Vec<aiden_worktrees::RemoteWorktreeWorkspace>> {
        let workspaces = self.stores.list_workspaces().ok()?;
        Some(workspaces.iter().filter_map(aiden_worktrees::RemoteWorktreeWorkspace::from_value).collect())
    }
}

fn desktop_new_worktrees(deps: &DesktopRemoteDeps) -> aiden_remote_server::chats::NewWorktrees {
    let platform = match deps.platform {
        Platform::MacOs => aiden_git::ExecPlatform::Darwin,
        Platform::Linux => aiden_git::ExecPlatform::Linux,
        Platform::Other => aiden_git::ExecPlatform::Windows,
    };
    let git = Arc::new(aiden_git::GitService::new(aiden_git::GitServiceOptions {
        git_binary: None,
        max_buffer_bytes: None,
        read_timeout_ms: None,
        env: aiden_core::EnvSnapshot::capture_all(),
        platform,
        clock: Arc::clone(&deps.clock),
        resolver: Arc::new(aiden_git::GitExecutableResolver::system(Arc::clone(&deps.clock))),
    }));
    let service = Arc::new(aiden_worktrees::create_remote_new_worktrees(DesktopNewWorktreeDeps {
        stores: deps.stores.clone(),
        git: Arc::clone(&git),
        user_data: deps.user_data.clone(),
        ids: Arc::clone(&deps.ids),
        clock: Arc::clone(&deps.clock),
    }));
    let to_host = |error: aiden_worktrees::RemoteNewWorktreeError| {
        let code = aiden_remote_proto::ErrorCode::parse(error.code.as_str());
        code.map_or_else(
            || HostError::msg(&error.message),
            |code| HostError::service(code, &error.message, error.status),
        )
    };
    let create: aiden_remote_server::chats::NewWorktreeCreate = {
        let service = Arc::clone(&service);
        Arc::new(move |device_id: &str, workspace_id: &str, text: &str, chat_id: &str| {
            let service = Arc::clone(&service);
            let (device_id, workspace_id, text, chat_id) =
                (device_id.to_owned(), workspace_id.to_owned(), text.to_owned(), chat_id.to_owned());
            Box::pin(async move {
                // Git and the coordinator block: keep them off the Remote server's workers.
                tokio::task::spawn_blocking(move || {
                    service.create(
                        &device_id,
                        &workspace_id,
                        &text,
                        &chat_id,
                        &aiden_worktrees::RemoteNewWorktreeOptions::default(),
                    )
                })
                .await
                .map_err(|_| HostError::msg("The worktree could not be made."))?
                .map(|made| aiden_remote_server::chats::NewWorktree {
                    workspace_id: made.workspace_id,
                    branch: made.branch,
                })
                .map_err(to_host)
            })
        })
    };
    let worktree_branch: aiden_remote_server::chats::NewWorktreeBranch = {
        let service = Arc::clone(&service);
        Arc::new(move |chat_id: &str, workspace_id: &str| {
            let branch = service.worktree_branch(chat_id, workspace_id, None);
            Box::pin(async move { branch })
        })
    };
    // The chat couldn't move into the worktree just made for it: remove it, never by force (TS
    // `workspaceWorktreeApplicationService.remove(..., { force: false })`).
    let discard: aiden_remote_server::chats::NewWorktreeDiscard = {
        let stores = deps.stores.clone();
        Arc::new(move |workspace_id: &str| {
            let stores = stores.clone();
            let git = Arc::clone(&git);
            let workspace_id = workspace_id.to_owned();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    crate::worktree_delete::discard_unused_worktree(&stores, &git, &workspace_id)
                        .map_err(HostError::msg)
                })
                .await
                .map_err(|_| HostError::msg("The worktree could not be removed."))?
            })
        })
    };
    aiden_remote_server::chats::NewWorktrees { create, discard: Some(discard), worktree_branch }
}

#[cfg(test)]
mod tests;
