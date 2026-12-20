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
    AcquireAuthorization, ChatProgressAuthorizePorts, ChatProgressAuthorizer, DeviceLookup, ProgressAuthorizeDevice,
    ReleaseAuthorization,
};
use aiden_remote_host::host_runs::{
    AskOutcome, HostRunControls, HostRunRegistry as RemoteRunRegistry, HostRunService, HostRunServiceOptions,
    RunInputMode,
};
use aiden_remote_host::ports::{HostRunsPort, ModelsPort};
use aiden_remote_host::progress_events::ChatProgressEvents;
use aiden_remote_host::state::StateRegistry;
use aiden_remote_host::streams::project::notification_of;
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_server::access::{RemoteApi, WorkspaceApiBuilder, memoize_workspace_api};
use aiden_remote_server::catalog::{RemoteModels, Workspaces};
use aiden_remote_server::chats::{
    AsyncFlagLookup, ChatAnalytics, ChatService, ChatServiceDeps, ChatSkills, ContextPressureProject,
    ContextPressureSource, SentMessageFacts, SummarySources, TurnRefusal, TurnRunner, TurnStart,
};
use aiden_remote_server::router::UsageSource;
use aiden_remote_server::run_records::RunRecordOrigin;
use aiden_remote_server::turn_extensions::RemoteTurnExtensions;
use aiden_remote_server::turn_start::{RemoteTurnEngine, RemoteTurnRoutes, start_remote_turn};
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use aiden_skills::HostSkills;

use crate::app::{AppEvent, UiEvent, UiSender};
use crate::turns::generation::{ProviderBook, Sessions};

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The desktop services a phone's workspace API runs on. Cheap to clone: every field is shared
/// with the window.
#[derive(Clone)]
pub struct DesktopRemoteDeps {
    /// The window's workspace service: a phone's change stops the same things the window's does.
    pub workspaces: Arc<aiden_remote_host::workspace_service::WorkspaceService>,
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
    /// The window's `chatDeletionGate`: a phone's delete closes turn admission like the window's.
    pub deletion: Arc<aiden_chats::deletion::ChatDeletionGate>,
    /// The window's fork-summary service (set once the background runtime starts).
    pub fork_summaries: Arc<std::sync::OnceLock<aiden_chat_orchestration::fork_summary::ForkSummaryService>>,
    /// `chatTitleService`: a phone's first turn gets a model-generated title (set in `start`).
    pub titles: Arc<std::sync::OnceLock<aiden_chat_orchestration::title::ChatTitleService>>,
    /// Chat → bound workspace folder for the coding tools.
    pub tool_folders: Arc<Mutex<HashMap<String, PathBuf>>>,
    /// Chat → (workspace, folder) for the prompt.
    pub chat_workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    /// The desktop's Agent Skills registry (phone skill turns and catalogs).
    pub skills: Option<Arc<HostSkills>>,
    /// The profile's home directory (private-directory checks on the chat store).
    pub home: PathBuf,
    /// Where `chat-read-markers.json` and `chat-triage.json` live.
    pub user_data: PathBuf,
    /// The window's Git service: the host feed reads repository identities from its status cache.
    pub git: Arc<aiden_git::GitService>,
    /// The host family (Git's executable/protocol family for workspace summaries).
    pub platform: Platform,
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
    /// The window's owed-turn runs: the only cards `decideOwedTurnApproval` answers.
    pub owed_runs: aiden_chat_orchestration::owed_turn_approvals::OwedTurnRuns,
    /// Bot chats' gate, pauses and owners; `None` where Bots aren't available.
    pub chat_bots: Option<aiden_remote_server::chats::ChatBots>,
    /// This computer's Bots as a paired computer lists them; `None` where Bots aren't available.
    pub bot_feed: Option<Arc<crate::bots::remote_lists::RemoteBotFeed>>,
    /// Refuses deleting a chat Telegram still answers in.
    pub chat_delete_guard: aiden_remote_server::chat_deletion::ChatDeleteGuard,
    /// Shared attachment store across workspace chats and Bot sessions (revoked on device unlink).
    pub attachments: Arc<aiden_remote_host::attachments::AttachmentStore>,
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
    /// The started generation service, for the phone turns' visible-turn leases. Set once by
    /// [`DesktopRemoteRuntime::attach`].
    service: std::sync::OnceLock<GenerationService>,
}

impl DesktopRemoteMirror {
    fn new(deps: &DesktopRemoteDeps) -> Self {
        Self { deps: deps.clone(), routes: Mutex::new(HashMap::new()), service: std::sync::OnceLock::new() }
    }

    fn set_service(&self, service: GenerationService) {
        self.service.set(service).ok();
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
        if let (Err(error), GenerationEventBody::Done(end)) = (&saved, &event.body) {
            event.body = GenerationEventBody::Error {
                message: format!("The response completed but could not be saved: {error}"),
                end: end.clone(),
            };
        }
        if let Some((channel, payload)) = notification_of(&event) {
            // `recordRunNotification(registry, streamId, channel, payload)`; a cancelled run ends
            // as cancelled, not done (`outcomeFor`).
            let run_channel = match &event.body {
                GenerationEventBody::Done(end) if end.cancelled => "chat:cancelled",
                _ => channel,
            };
            self.deps.run_records.publish(&event.stream_id, run_channel, &Value::Object(payload.clone()));
            if matches!(event.body, GenerationEventBody::Approval(_)) {
                self.deps.ui.try_send(UiEvent::App(AppEvent::PendingAttentionChanged));
            }
            route.controller.owner.send(channel, &Value::Object(payload)).ok();
        }
        if let GenerationEventBody::ApprovalWithdrawn { approval_id, .. } = &event.body {
            self.deps.run_records.resolve_attention(approval_id);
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
        if !aiden_chat_orchestration::reply::should_save_reply(end) {
            if let Some(service) = service {
                service.rollback_visible_turn(stream_id, false);
            }
            return Ok(());
        }
        let message_id = format!("message_{}", self.deps.ids.uuid());
        let message = aiden_chat_orchestration::reply::assistant_reply(
            &message_id,
            end,
            Some(route.model.as_str()),
            self.deps.clock.now_ms() as f64,
        );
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
    /// The live host feed (`GET /host/events`), built once per runtime.
    host_feed: std::sync::OnceLock<Arc<aiden_remote_host::host_feed::HostFeedService>>,
    /// The chat-index and run-journal listeners that invalidate the host feed.
    host_feed_hooks: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    /// `llmClient.answerQuestionnaireAsHost` for the window's own runs (set once the window's
    /// extensions exist): a paired controller answers a window run's question.
    window_questions: std::sync::OnceLock<WindowQuestionAnswer>,
    /// `POST /providers` (`AidenRemoteProviderService`), attached once the app's provider
    /// services exist (`set_provider_services`).
    provider_creation: std::sync::OnceLock<Arc<aiden_remote_server::providers::RemoteProviderService>>,
    /// NOTE D-remote-d: the window's keep-awake controller, filled in `App::start`; read by
    /// `/server/keep-awake` before and after.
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
            self.deps.random.clone(),
            self.deps.home.clone(),
            self.deps.user_data.clone(),
            instance_id,
            registry,
            runtime,
            Some(cache),
            crate::remote_workspaces::DesktopWorkspaceHooks {
                workspaces: Some(Arc::clone(&self.deps.workspaces)),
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
                let feed = Arc::downgrade(&feed);
                bots.on_change(Arc::new(move || {
                    if let Some(feed) = feed.upgrade() {
                        feed.invalidate();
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

    /// `revokeAidenRemoteRuntimeDevice` (as `aiden serve`'s `Host::revoke_device`): commits
    /// `revokedAt` first, then cancels and removes the device's streams (which stops their runs
    /// through the cancel hook), denies its pending approvals and questions, and drops its
    /// one-use uploads. Before any API was served only the device state changes.
    pub async fn revoke_device(&self, registry: &StateRegistry, device_id: &str) -> Result<bool, String> {
        struct NoWorkspaceOwners;
        impl aiden_remote_host::revocation::DeviceResource for NoWorkspaceOwners {
            fn revoke_device(&self, _device_id: &str) {}
        }
        // The run and progress streams are host-side subscriptions; revocation closes them
        // without cancelling any Mac-owned work (`revokeDevice`).
        if let Some(runs) = self.host_runs_service.get() {
            runs.revoke_device(device_id);
        }
        if let Some(progress) = self.chat_progress.get() {
            progress.revoke_device(device_id);
        }
        // A revoked device's live host feed closes (TS `hostFeed.revokeDevice`).
        if let Some(feed) = self.host_feed.get() {
            feed.revoke_device(device_id);
        }
        let served = lock(&self.served).clone();
        let streams = served.as_ref().and_then(|api| api.streams.clone());
        let chats = served.as_ref().and_then(|api| api.chats.clone());
        let resources = aiden_remote_host::revocation::RevocationResources {
            state: registry,
            streams: streams.as_ref(),
            chats: chats.as_deref().map(|chats| chats as &dyn aiden_remote_host::revocation::DeviceResource),
            workspace_owners: &NoWorkspaceOwners,
        };
        aiden_remote_host::revocation::revoke_runtime_device(&resources, device_id)
            .await
            .map_err(|error| error.to_string())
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
                Arc::new(move |run_id: &str, chat_id: &str, prompt_id: &str, response: &Value| {
                    let Some(runtime) = runtime.upgrade() else { return AskOutcome::Rejected };
                    if runtime.is_owed_turn_question(prompt_id) {
                        return if runtime.answer_owed_turn_question(chat_id, prompt_id, response) {
                            AskOutcome::Answered
                        } else {
                            AskOutcome::Rejected
                        };
                    }
                    let owner = runtime.run_owner_document(run_id);
                    if runtime.deps.extensions.respond_question_value(prompt_id, response, &owner) {
                        return AskOutcome::Answered;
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
            let authorize_bot = Arc::new(|_device_id: String, _chat_id: String, _bot_id: String| {
                Box::pin(async { Ok(false) }) as BoxFut<'static, aiden_remote_host::HostResult<bool>>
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
                        as BoxFut<
                            'static,
                            aiden_remote_host::HostResult<
                                aiden_remote_host::chat_progress_authorize::AuthorizedProgressChat,
                            >,
                        >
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
            Arc::new(ChatProgressService::new(
                ChatProgressPorts { instance_id, authorize, app_controls_enabled: None, read_todo, events, now },
                self.deps.ids.uuid(),
            ))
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
        let served = lock(&self.served).clone();
        if let Some(streams) = served.as_ref().and_then(|api| api.streams.clone())
            && streams.respond_question_from_host(chat_id, prompt_id, response)
        {
            return true;
        }
        self.answer_owed_turn_question(chat_id, prompt_id, response)
    }

    /// Whether `approval_id` belongs to a run tracked in `owed_runs` (no owning window).
    fn is_owed_turn_approval(&self, approval_id: &str) -> bool {
        self.deps.host_runs.run_for_prompt(approval_id).is_some_and(|run_id| self.deps.owed_runs.contains(&run_id))
    }

    /// Whether `prompt_id` is a question belonging to a run tracked in `owed_runs` (no owning window).
    fn is_owed_turn_question(&self, prompt_id: &str) -> bool {
        self.deps.host_runs.run_for_prompt(prompt_id).is_some_and(|run_id| self.deps.owed_runs.contains(&run_id))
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
        let Some(engine) = self.engine() else { return false };
        let resolution = if decision == ApprovalDecision::Allow { "allow" } else { "deny" };
        let decision = match decision {
            ApprovalDecision::Allow => RunDecision::Allow { scope: run_scope(scope) },
            ApprovalDecision::Deny => RunDecision::Deny,
        };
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
            Box::pin(async move { runtime.build(&registry) })
        }))
    }

    /// The API the router serves: chats, streams, workspaces, models and usage.
    pub fn build(self: &Arc<Self>, registry: &Arc<StateRegistry>) -> Result<RemoteApi, String> {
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
        // `POST /questions/{id}/respond`: settles a phone turn's `ask_user_question` prompt.
        stream_options.respond_question = Some({
            let extensions = Arc::clone(&self.deps.extensions);
            Arc::new(move |prompt_id, response, owner| extensions.respond_question(prompt_id, response, owner))
        });
        let streams = StreamService::new(stream_options).map_err(|error| error.to_string())?;
        let uuid = {
            let ids = Arc::clone(&self.deps.ids);
            Arc::new(move || ids.uuid()) as Arc<dyn Fn() -> String + Send + Sync>
        };
        // `DELETE /chats/{id}` runs the shared deletion: the gate closes admission, the chat's
        // journal and tool effects go, and the window drops its state for the chat.
        let on_deleted: aiden_remote_server::chat_deletion::OnChatDeleted = {
            let sessions = Arc::clone(&self.deps.sessions);
            let effects = Arc::clone(&self.deps.effects);
            let ui = self.deps.ui.clone();
            Arc::new(move |chat_id: &str| {
                if let Err(error) = effects.delete_chat(chat_id) {
                    eprintln!("aiden: could not delete the chat's tool effects: {error}");
                }
                if let Err(error) = sessions.delete_chat(chat_id) {
                    eprintln!("aiden: could not delete the chat's journal: {error}");
                }
                ui.try_send(UiEvent::App(AppEvent::RemoteChatDeleted { chat_id: chat_id.to_owned() }));
            })
        };
        let mut service = ChatService::new(ChatServiceDeps {
            store: Arc::new(
                aiden_remote_server::chat_deletion::GatedChats::new(
                    self.deps.chats.clone(),
                    Arc::clone(&self.deps.deletion),
                    on_deleted,
                )
                .with_guard(Arc::clone(&self.deps.chat_delete_guard)),
            ),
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
            markers: Some(Arc::new(aiden_chats::ChatReadMarkerStore::new(
                self.deps.user_data.clone(),
                Some(Arc::clone(&self.deps.clock)),
                None,
            ))),
            triage: Some(Arc::new(aiden_chats::ChatTriageStore::new(
                &self.deps.user_data,
                Some(Arc::clone(&self.deps.clock)),
                None,
            ))),
        });
        if let Some(bots) = &self.deps.chat_bots {
            service = service.with_bots(bots.clone());
        }
        if let Some(skills) = &self.deps.skills {
            service = service.with_skills(chat_skills(
                Arc::clone(skills),
                Arc::clone(registry),
                Arc::clone(&self.deps.workspace_mutations),
            ));
        }
        // `deviceSupportsQuestionPrompts`: a live device that negotiated `questions:respond`
        // gets the turn's `ask_user_question` prompts; any other has the call refused.
        service =
            service.with_question_prompts(device_question_prompts(Arc::clone(registry))).with_forks(desktop_forks(
                self.deps.chats.clone(),
                Arc::clone(&turns),
                workspaces.clone(),
                Arc::clone(&self.deps.deletion),
                self.deps.fork_summaries.get().cloned(),
                Arc::clone(&self.deps.sessions),
            ));
        // Revision 64: a phone hears why a chat's folder is gone before its turn is stored, and a
        // device that negotiated Continue in a new chat may continue the chat elsewhere.
        service = service
            .with_workspace_folder_refusal(desktop_workspace_folder_refusal(
                workspaces.clone(),
                aiden_remote_server::chats::WorkspaceFolderRefusalHost::Mac,
            ))
            .with_continue_in_new_chat(device_continue_in_new_chat(Arc::clone(registry)))
            .with_context_pressure(desktop_context_pressure(&self.deps))
            .with_inline_visuals(desktop_inline_visuals(&self.deps))
            .with_device_is_outside_app(desktop_device_is_outside_app(Arc::clone(registry)))
            .with_analytics(desktop_chat_analytics(Arc::clone(registry), workspaces.clone()))
            // `chat:new-worktree`: a phone's first message in a Git workspace can start in a new
            // managed worktree, through the window's own first-message coordinator.
            .with_new_worktrees(desktop_new_worktrees(&self.deps));
        let chats = Arc::new(service);
        let usage: Arc<dyn UsageSource> = Arc::new(DesktopUsage { usage: Arc::clone(&self.deps.usage) });
        let api = RemoteApi {
            chats: Some(chats),
            streams: Some(streams),
            workspaces: Some(workspaces),
            models: Some(models),
            usage: Some(usage),
            settle: None,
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
            stores.settings.load().ok().and_then(|document| document.get("settings").cloned()).unwrap_or(Value::Null)
        }),
    )
}

/// `chat-skills-v1`: the desktop registry's catalog, fresh resolver and the device's negotiated
/// `skills:invoke` grant.
fn chat_skills(
    skills: Arc<HostSkills>,
    registry: Arc<StateRegistry>,
    gate: Arc<aiden_skills::workspace_gate::WorkspaceMutationGate>,
) -> ChatSkills {
    let catalog = Arc::clone(&skills);
    let grant = Arc::clone(&registry);
    ChatSkills {
        device_supports: Some(Arc::new(move |device_id: &str| {
            let registry = Arc::clone(&grant);
            let device_id = device_id.to_owned();
            Box::pin(async move {
                registry.device_has_capability(&device_id, aiden_remote_proto::Capability::SkillsInvoke).await
            }) as BoxFut<'static, bool>
        })),
        catalog: Some(Arc::new(move |workspace_id: &str| {
            let listed = catalog.catalog(workspace_id);
            Box::pin(async move { listed })
        })),
        bot_catalog: None,
        resolve: Some(skills.resolver()),
        gate,
    }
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

/// `deviceSupportsContinueInNewChat`: a live device that negotiated `chat:continue-in-new-chat`.
fn device_continue_in_new_chat(registry: Arc<StateRegistry>) -> aiden_remote_server::chats::SkillGrantLookup {
    Arc::new(move |device_id: &str| {
        let registry = Arc::clone(&registry);
        let device_id = device_id.to_owned();
        Box::pin(async move {
            registry.device_has_capability(&device_id, aiden_remote_proto::Capability::ChatContinueInNewChat).await
        })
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
        // NOTE S-green: compile fix for D-remote-a3's new ChatAnalytics.skill; the desktop has no
        // skill_used reporter yet (D-remote-a3 to wire it).
        skill: None,
    }
}

/// `inlineVisuals()`: the Mac's Appearance preference a phone's turn draws with (revision 28).
/// `normalizeAppearanceConfig` reads an unknown stored value as `automatic`.
fn desktop_inline_visuals(deps: &DesktopRemoteDeps) -> aiden_remote_server::chats::InlineVisualsLookup {
    let stores = Arc::clone(&deps.stores);
    Arc::new(move || {
        let stores = Arc::clone(&stores);
        Box::pin(async move {
            let value = stores.settings.load().ok().and_then(|document| {
                document.get("settings")?.get("appearance")?.get("inlineVisuals")?.as_str().map(str::to_owned)
            });
            Some(match value.as_deref() {
                Some("off") => "off".to_owned(),
                Some("on_request") => "on_request".to_owned(),
                _ => "automatic".to_owned(),
            })
        })
    })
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
    store: Arc<ChatStore>,
    turns: Arc<dyn TurnRunner>,
    workspaces: Arc<Workspaces>,
    deletion: Arc<aiden_chats::deletion::ChatDeletionGate>,
    fork_summaries: Option<aiden_chat_orchestration::fork_summary::ForkSummaryService>,
    sessions: Arc<Sessions>,
) -> aiden_remote_server::chats::ForkDeps {
    use aiden_remote_host::ports::WorkspacesPort as _;
    let mut forks = aiden_remote_server::chats::StoreForks::new(
        store,
        Arc::new(move |chat_id: &str| !deletion.is_deleting(chat_id) && !turns.is_busy(chat_id)),
        {
            let workspaces = Arc::clone(&workspaces);
            Arc::new(move |workspace_id: &str| matches!(workspaces.get(workspace_id), Ok(Some(_))))
        },
    )
    // Revision 64: a fork may continue a chat whose folder is gone in another workspace.
    .with_continue(desktop_workspace_folder_missing(Arc::clone(&workspaces)));
    // A host without persistent journals (tests) keeps the visible-history rebuild.
    if let Some(store) = sessions.pi_store() {
        forks = forks.with_journal(Arc::new(aiden_chat_orchestration::fork_journal::StoreForkJournal::new(store)));
    }
    if let Some(summaries) = fork_summaries.clone() {
        forks = forks.with_summaries(Arc::new(move |chat_id: &str| drop(summaries.run(chat_id))));
    }
    aiden_remote_server::chats::ForkDeps {
        service: Arc::new(forks),
        admit_workspace: Arc::new(|_: &str| aiden_remote_server::chats::WorkspaceAdmission {
            is_aborted: Box::new(|| false),
            release: Box::new(|| {}),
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
        if !workspace_id.is_empty()
            && let Some(folder) = workspaces.folder(&workspace_id)
        {
            lock(&deps.chat_workspaces).insert(chat_id.to_owned(), (workspace_id.clone(), folder.clone()));
            lock(&deps.tool_folders).insert(chat_id.to_owned(), folder);
        }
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
        // `recordRunBegin(registry, streamId, chatId, owner)` with a remote owner.
        self.deps.run_records.begin(&start.stream_id, &start.chat_id, RunRecordOrigin::Remote);
        self.deps.progress_events.begin(&start.chat_id, &start.stream_id);
        self.mirror.insert_route(
            start.stream_id.clone(),
            Route {
                controller,
                chat_id: start.chat_id.clone(),
                turn_id: start.turn_id.clone(),
                model: start.model_id.clone(),
            },
        );
        // The open window follows the phone's run live (its saved message shows at once).
        self.deps.ui.try_send(UiEvent::App(AppEvent::RemoteTurnStarted {
            chat_id: start.chat_id.clone(),
            stream_id: start.stream_id.clone(),
            provider_id: start.provider_id.clone(),
            model: start.model_id.clone(),
        }));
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
                titles: deps.titles.get().cloned(),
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
                tokio::task::spawn_blocking(move || discard_new_worktree(&stores, &git, &workspace_id))
                    .await
                    .map_err(|_| HostError::msg("The worktree could not be removed."))?
            })
        })
    };
    aiden_remote_server::chats::NewWorktrees { create, discard: Some(discard), worktree_branch }
}

/// Removes an unused managed worktree and its workspace without `--force`: a worktree that
/// gained changes stays where it is.
fn discard_new_worktree(
    stores: &aiden_config::PortableConfigStores,
    git: &aiden_git::GitService,
    workspace_id: &str,
) -> aiden_remote_host::HostResult<()> {
    let workspace = stores.get_workspace(workspace_id).map_err(|error| HostError::msg(error.to_string()))?;
    let Some(managed) = workspace.as_ref().and_then(|workspace| workspace.get("managedWorktree")) else {
        return Ok(());
    };
    let field = |key: &str| managed.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let (repository, worktree) = (field("repositoryPath"), field("worktreePath"));
    let removed = git
        .run(std::path::Path::new(&repository), &["worktree", "remove", "--", &worktree], &Default::default())
        .map_err(|error| HostError::msg(error.message))?;
    if removed.exit_code != 0 {
        return Err(HostError::msg("The unused worktree has changes, so Aiden left it in place."));
    }
    stores.remove_workspace(workspace_id).map_err(|error| HostError::msg(error.to_string()))?;
    // `removeWorkspace`: the workspace's saved artifacts go with its record.
    if let Some(user_data) = stores.local.path().ok().and_then(|path| path.parent().map(std::path::Path::to_path_buf)) {
        crate::artifacts_ui::remove_workspace_artifacts(&user_data, workspace_id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::launch::{bootstrap, launch_env, test_profile};
    use aiden_chats::NewChat;
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_json::json;

    #[test]
    fn remote_chat_context_pressure_applies_configured_compaction_reserve() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = test_profile(dir.path());
        std::fs::create_dir_all(paths.user_data.join("chats")).expect("chats dir");
        bootstrap(&paths).expect("bootstrap profile");
        let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
        let app = App::new(paths, env);

        let mut model_metadata = std::collections::BTreeMap::new();
        model_metadata.insert(
            "test-model".to_owned(),
            aiden_provider_prefs::types::ProviderModelMetadata {
                source: "lmstudio".to_owned(),
                context_length: Some(32_768.0),
                ..aiden_provider_prefs::types::ProviderModelMetadata::default()
            },
        );
        app.services.providers.set(vec![aiden_provider_prefs::types::Provider {
            id: "lm-studio".to_owned(),
            kind: "openai".to_owned(),
            label: "LM Studio".to_owned(),
            base_url: "http://127.0.0.1:1234/v1".to_owned(),
            models: vec!["test-model".to_owned()],
            model_metadata: Some(model_metadata),
            deployment: Some("local".to_owned()),
            ..aiden_provider_prefs::types::Provider::default()
        }]);
        let created = app
            .services
            .chats
            .create(NewChat {
                provider_id: Some("lm-studio".to_owned()),
                model: Some("test-model".to_owned()),
                ..NewChat::default()
            })
            .expect("create chat");
        let chat_id = created.get("id").and_then(Value::as_str).expect("chat id").to_owned();

        let default_prefs = crate::turns::context_lifecycle::turn_compaction_preferences(&app.services.stores);
        let before = chat_context_pressure(
            &app.services.chats,
            &app.services.sessions,
            &app.services.providers,
            &default_prefs,
            &chat_id,
            None,
            1_000,
        )
        .expect("default remote pressure");

        let budget = json!({ "reserveTokens": 12_000, "keepRecentTokens": 1_000 });
        app.services
            .config
            .set_settings(&json!({ "compactionModelOverrides": { "lm-studio/test-model": budget } }))
            .expect("save override");
        let updated_prefs = crate::turns::context_lifecycle::turn_compaction_preferences(&app.services.stores);
        let after = chat_context_pressure(
            &app.services.chats,
            &app.services.sessions,
            &app.services.providers,
            &updated_prefs,
            &chat_id,
            None,
            1_000,
        )
        .expect("overridden remote pressure");

        let field = |obj: &aiden_json::Object, key: &str| obj.get(key).and_then(Value::as_f64).expect(key);
        assert!(
            field(&after, "reservedTokens") > field(&before, "reservedTokens"),
            "{:?} -> {:?}",
            before.get("reservedTokens"),
            after.get("reservedTokens")
        );
        assert!(field(&after, "inputBudgetTokens") < field(&before, "inputBudgetTokens"));
    }

    #[test]
    fn owed_turn_approval_refusal_never_falls_through_to_window_run_approval_and_pending_fallbacks_work() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = test_profile(dir.path());
        std::fs::create_dir_all(paths.user_data.join("chats")).expect("chats dir");
        bootstrap(&paths).expect("bootstrap profile");
        let clock = Arc::new(aiden_core::FakeClock::new(10_000));
        let mut env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
        env.clock = clock.clone();
        let mut app = App::new(paths, env);
        app.start(Arc::new(|| {}));
        let remote_rt = app.services.remote.runtime_for_test().expect("attached remote runtime");

        // Register an owed run on chat-1 with an owner-only tool (`classify`) approval card.
        app.services.owed_runs.insert("owed-run-1");
        app.services.host_runs.begin(
            "owed-run-1",
            "chat-1",
            aiden_chat_orchestration::host_runs::HostRunOrigin::Headless,
        );
        app.services.host_runs.publish(
            "owed-run-1",
            "chat:approval",
            &json!({
                "approvalId": "apr-classify",
                "toolName": "classify",
                "toolCallId": "tc-1",
                "summary": "Classify message",
                "scopes": ["once", "chat"]
            }),
        );

        // `pending_approval_for_chat` falls back to the owed card: can_allow = false, scopes = None.
        let card = remote_rt.pending_approval_for_chat("chat-1").expect("owed pending approval");
        assert_eq!(card.approval_id, "apr-classify");
        assert!(!card.can_allow, "classify cannot be allowed away from owning window");
        assert_eq!(card.scopes, None, "owner-only tool offers no scopes away from owner");
        assert!(remote_rt.pending_approval_for_chat("chat-other").is_none());

        // `approve_window_run_as_host` MUST refuse owed-turn approvals (no bypass!).
        assert!(remote_rt.is_owed_turn_approval("apr-classify"));
        assert!(!remote_rt.approve_window_run_as_host("chat-1", "apr-classify", ApprovalDecision::Allow, None));
        assert!(!remote_rt.respond_approval_from_host("chat-1", "apr-classify", ApprovalDecision::Allow, None));
        assert!(!remote_rt.respond_approval_from_host("chat-other", "apr-classify", ApprovalDecision::Deny, None));

        // Register an allowable tool (`run_command`) owed approval card to verify scope stripping (`once` dropped).
        app.services.host_runs.publish(
            "owed-run-1",
            "chat:approval",
            &json!({
                "approvalId": "apr-cmd",
                "toolName": "run_command",
                "toolCallId": "tc-2",
                "summary": "Run tests",
                "scopes": ["once", "chat", "always"]
            }),
        );
        app.services.host_runs.resolve_attention("apr-classify", None);
        let cmd_card = remote_rt.pending_approval_for_chat("chat-1").expect("allowable owed card");
        assert_eq!(cmd_card.approval_id, "apr-cmd");
        assert!(cmd_card.can_allow);
        assert_eq!(cmd_card.scopes, Some(vec![ApprovalScope::Chat, ApprovalScope::Always]));

        // Register an owed-turn question and verify `pending_question_for_chat` + chat scoping.
        app.services.host_runs.publish(
            "owed-run-1",
            "chat:questionnaire",
            &json!({
                "promptId": "q-owed-1",
                "toolCallId": "tc-q1",
                "questions": [{
                    "header": "Target",
                    "question": "Which target?",
                    "multiSelect": false,
                    "options": [
                        { "label": "Staging", "description": "Deploy to staging environment" },
                        { "label": "Production", "description": "Deploy to production environment" }
                    ]
                }]
            }),
        );
        let q = remote_rt.pending_question_for_chat("chat-1").expect("owed pending question");
        assert_eq!(q.prompt_id, "q-owed-1");
        assert!(remote_rt.pending_question_for_chat("chat-other").is_none());
        assert!(remote_rt.is_owed_turn_question("q-owed-1"));
        assert!(!remote_rt.respond_question_from_host("chat-other", "q-owed-1", &json!({ "answers": [] })));

        // After the 5-minute owed-turn lifetime passes, both cards expire and are refused.
        clock.advance(5 * 60 * 1_000);
        assert!(remote_rt.pending_approval_for_chat("chat-1").is_none());
        assert!(remote_rt.pending_question_for_chat("chat-1").is_none());
        assert!(!remote_rt.respond_approval_from_host("chat-1", "apr-cmd", ApprovalDecision::Allow, None));
        assert!(!remote_rt.approve_window_run_as_host("chat-1", "apr-cmd", ApprovalDecision::Allow, None));
        assert!(!remote_rt.respond_question_from_host("chat-1", "q-owed-1", &json!({ "answers": [] })));
    }
}
