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

use aiden_chat_orchestration::owner::RemoteGenerationOwnerController;
use aiden_chat_orchestration::{ChatTurnAdmission, CommandSender, GenerationService, GenerationSink};
use aiden_chats::store::{AppendMeta, ChatStore};
use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{
    AgentCommand, ApprovalDecision as RunDecision, CancelOrigin, GenerationEnd, GenerationEvent, GenerationEventBody,
    GenerationOwner, GenerationOwnerKind,
};
use aiden_json::Value;
use aiden_limits::ports::usage_read;
use aiden_limits::usage_store::UsageStore;
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::HostError;
use aiden_remote_host::ports::ModelsPort;
use aiden_remote_host::state::StateRegistry;
use aiden_remote_host::streams::project::notification_of;
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_server::access::{RemoteApi, WorkspaceApiBuilder, memoize_workspace_api};
use aiden_remote_server::catalog::{RemoteModels, Workspaces};
use aiden_remote_server::chats::{
    ChatService, ChatServiceDeps, ChatSkills, SummarySources, TurnRefusal, TurnRunner, TurnStart,
};
use aiden_remote_server::router::UsageSource;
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
            route.controller.owner.send(channel, &Value::Object(payload)).ok();
        }
        if terminal {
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
}

impl DesktopRemoteRuntime {
    /// A runtime over the desktop's services; [`Self::attach`] connects the generation service
    /// once it has started.
    pub fn new(deps: DesktopRemoteDeps) -> Self {
        let mirror = Arc::new(DesktopRemoteMirror::new(&deps));
        Self { deps, engine: Arc::new(Mutex::new(None)), mirror, served: Mutex::new(None) }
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
        let mut service = ChatService::new(ChatServiceDeps {
            store: self.deps.chats.clone(),
            streams: streams.clone(),
            models: models.clone(),
            turns: turns.clone(),
            now: now.clone(),
            random: Arc::clone(&self.deps.random),
            uuid,
        })
        .map_err(|error| error.to_string())?;
        service = service.with_summary_sources(SummarySources {
            title_pending: Arc::new(|_: &str| false),
            active: Arc::new(std::collections::HashSet::new),
            approvals: Arc::new(std::collections::HashSet::new),
            inputs: Arc::new(std::collections::HashSet::new),
            run_times: Arc::new(|_: &str| None),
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
        if let Some(skills) = &self.deps.skills {
            service = service.with_skills(chat_skills(Arc::clone(skills), Arc::clone(registry)));
        }
        // `deviceSupportsQuestionPrompts`: a live device that negotiated `questions:respond`
        // gets the turn's `ask_user_question` prompts; any other has the call refused.
        service = service
            .with_question_prompts(device_question_prompts(Arc::clone(registry)))
            .with_forks(desktop_forks(self.deps.chats.clone(), Arc::clone(&turns), workspaces.clone()));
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

/// The desktop generation sink: the window's coalescing sink plus the phone streams.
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
fn chat_skills(skills: Arc<HostSkills>, registry: Arc<StateRegistry>) -> ChatSkills {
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
        gate: aiden_skills::workspace_mutation_gate(),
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
/// and the source's workspace must still be in the catalog. A forked chat has no Pi journal yet,
/// so its first turn seeds one from the copied history.
fn desktop_forks(
    store: Arc<ChatStore>,
    turns: Arc<dyn TurnRunner>,
    workspaces: Arc<Workspaces>,
) -> aiden_remote_server::chats::ForkDeps {
    use aiden_remote_host::ports::WorkspacesPort as _;
    aiden_remote_server::chats::ForkDeps {
        service: Arc::new(aiden_remote_server::chats::StoreForks::new(
            store,
            Arc::new(move |chat_id: &str| !turns.is_busy(chat_id)),
            Arc::new(move |workspace_id: &str| matches!(workspaces.get(workspace_id), Ok(Some(_)))),
        )),
        admit_workspace: Arc::new(|_: &str| aiden_remote_server::chats::WorkspaceAdmission {
            is_aborted: Box::new(|| false),
            release: Box::new(|| {}),
        }),
        summaries: None,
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
        let decision = match decision {
            ApprovalDecision::Allow => RunDecision::Allow { scope: run_scope(scope) },
            ApprovalDecision::Deny => RunDecision::Deny,
        };
        engine.commands.send(AgentCommand::Approve {
            approval_id: approval_id.to_owned(),
            owner: GenerationOwner { kind: GenerationOwnerKind::Remote, id: owner_document_id.to_owned() },
            decision,
            reply: Box::new(|_| {}),
        })
    }
}
