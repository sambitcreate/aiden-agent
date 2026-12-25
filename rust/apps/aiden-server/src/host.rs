//! Opening a profile as a Remote host: refuse when Electron or another Rust process owns it,
//! take the lease, load the TLS identity and state registry, wire chats, turns, models,
//! workspaces and usage, and serve the router on the LAN listener.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::{GenerationService, ServiceDeps, open_rule_book};
use aiden_chats::store::{ChatStore, ChatStoreOptions};
use aiden_compaction::ProviderRetry;
use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
use aiden_core::{Clock, IdSource};
use aiden_profile::{HostProbe, LeaseError, LockOwner, ProfileLease, RuntimeProfileId};
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::chat_progress::{ChatProgressPorts, ChatProgressService};
use aiden_remote_host::chat_progress_authorize::{
    AcquireAuthorization, ChatProgressAuthorizePorts, ChatProgressAuthorizer, DeviceLookup, ProgressAuthorizeDevice,
    ReleaseAuthorization,
};
use aiden_remote_host::host_runs::{
    AskOutcome, HostRunControls, HostRunOptions, HostRunRegistry as RemoteRunRegistry, HostRunService,
    HostRunServiceOptions, RunInputMode,
};
use aiden_remote_host::pairing::{PairingDependencies, PairingService, PairingTransport};
use aiden_remote_host::ports::HostRunsPort;
use aiden_remote_host::progress_events::ChatProgressEvents;
use aiden_remote_host::state::{
    DataStoreStateStorage, DeviceType, StateDependencies, StateRegistry, SystemStateDependencies, create_default_state,
};
use aiden_remote_host::streams::journal::{DESKTOP_JOURNAL_FILE, StreamJournal};
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_server::chats::{ChatService, ChatServiceDeps, SummarySources, TurnRunner};
use aiden_remote_server::router::{RequestLog, Router, RouterDeps};
use aiden_remote_server::run_records::RunRecorders;
use aiden_remote_server::server::{BindMode, ListenerOptions, RunningServer, TlsConfigCell};
use aiden_remote_server::sse::SseTiming;
use aiden_remote_tls::{TlsIdentity, TlsIdentityOptions, load_or_create_tls_identity};
use base64::Engine as _;
use tokio_util::sync::CancellationToken;

use crate::catalog::{Workspaces, models};
use crate::runtime::{
    AskPolicy, Limits, PiRuntime, Prompt, ProviderBook, ServerMemoryFacts, ServerUsageRecorder, Sessions,
    WorkspaceTools,
};
use crate::turns::{TurnBook, Turns};

/// `<userData>/aiden-remote-identity`.
pub const IDENTITY_DIR: &str = "aiden-remote-identity";

/// Why a profile cannot be served.
#[derive(Debug, thiserror::Error)]
pub enum HostOpenError {
    /// Electron (`ProcessSingleton`) has the profile open.
    #[error(
        "Aiden Agent (pid {pid}) is using this profile. Quit it first, or run aiden-server with another --profile-dir."
    )]
    DesktopRunning {
        /// The live owner.
        pid: u32,
    },
    /// Another Rust process holds the lease.
    #[error("Another Aiden process (aiden-desktop or aiden-server) is using this profile.")]
    LeaseHeld,
    /// Anything else, with a safe message.
    #[error("{0}")]
    Failed(String),
}

/// What [`Host::open`] needs.
#[derive(Clone)]
pub struct HostOptions {
    /// Electron's userData.
    pub user_data: PathBuf,
    /// The portable root (`~/.aiden`).
    pub config_dir: PathBuf,
    /// The home directory.
    pub home: PathBuf,
    /// Which profile.
    pub profile: RuntimeProfileId,
    /// Wall clock.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
    /// Randomness.
    pub random: Arc<dyn RandomSource>,
    /// Credential derivation and randomness for the registry (`None`: scrypt on the blocking pool).
    pub state_deps: Option<Arc<dyn StateDependencies>>,
    /// The `SingletonLock` probe.
    pub host_probe: Arc<dyn HostProbe>,
    /// The LAN name phones use (`<name>.local`).
    pub endpoint_host: String,
    /// Every name the certificate must cover.
    pub certificate_hostnames: Vec<String>,
    /// The computer name for a new state document.
    pub computer_name: String,
    /// `appVersion`.
    pub app_version: String,
    /// What `run_command` children see.
    pub child_env: Vec<(String, String)>,
    /// SSE timing.
    pub sse: SseTiming,
    /// Request log sink.
    pub log: Arc<dyn Fn(&RequestLog) + Send + Sync>,
    /// The clock the TLS identity is issued and renewed against (`None`: `clock`; TS
    /// `identityNow`).
    pub identity_clock: Option<Arc<dyn Clock>>,
    /// How often a running listener reloads the identity (TS `TLS_REFRESH_INTERVAL_MS`).
    pub tls_refresh_interval: Duration,
    /// The fresh-profile candidates (`None`: the profile's range; TS `portCandidates`).
    pub port_candidates: Option<Vec<u32>>,
}

/// TS `TLS_REFRESH_INTERVAL_MS`: a listener reloads its identity daily so the leaf renews
/// inside its 7-day window without a restart.
pub const TLS_REFRESH_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// The log entry for a failed identity reload: a fixed code, never the path or the error text.
fn tls_refresh_failed() -> RequestLog {
    RequestLog {
        request_id: String::new(),
        route: "tls_refresh",
        method: "INTERNAL".to_owned(),
        route_path: None,
        status: 500,
        latency_ms: 0,
        device_id_suffix: None,
        error_code: Some("remote_tls_refresh_failed".to_owned()),
    }
}

/// The request log line: route category, status class, latency and error code only.
pub fn log_line(entry: &RequestLog) -> String {
    let class = format!("{}xx", entry.status / 100);
    match &entry.error_code {
        Some(code) => format!("{} {class} {}ms {code}", entry.route, entry.latency_ms),
        None => format!("{} {class} {}ms", entry.route, entry.latency_ms),
    }
}

/// An open profile, ready to serve.
pub struct Host {
    /// The request handler.
    pub router: Arc<Router>,
    /// Devices.
    pub registry: Arc<StateRegistry>,
    /// Pairing windows.
    pub pairing: Arc<PairingService>,
    /// Chats.
    pub chats: Arc<ChatService>,
    /// The turn runner the chat service starts phone turns through.
    pub turns: Arc<Turns>,
    /// Run streams.
    pub streams: StreamService,
    /// Host run streams and controls (`/runs/*`).
    pub host_runs: Arc<HostRunService>,
    /// Chat progress projections and streams.
    pub progress: Arc<ChatProgressService>,
    /// Durable Pi runtime effect store (`pi-runtime-effects-v1.sqlite`).
    pub effects: Arc<aiden_agent_runtime::effects::EffectStore>,
    /// Lazy MCP client manager (connects only when a turn or explicit status check asks).
    pub mcp: Arc<aiden_chat_orchestration::mcp::McpManager>,
    /// NOTE G-hooksgoals: Owner-approved shell hooks service (`<userData>/hooks`).
    pub hooks: aiden_hooks::HookService,
    /// Portable credential snapshot listener & serialized mutation lane (`portable-credential-snapshot.ts`).
    pub credential_snapshot: Arc<aiden_config::credential_snapshot::PortableCredentialSnapshot>,
    /// The TLS identity the profile opened with (the server pin and CA never change on renewal).
    pub tls: TlsIdentity,
    /// The live host feed (kept for the router's subscriptions and the workspace notifier).
    pub host_feed: Arc<aiden_remote_host::host_feed::HostFeedService>,
    /// The phones' hint feed (`/inbox/events`).
    inbox_hints: aiden_remote_host::inbox_hints::InboxHints,
    /// Stops the run journal reporting to the hint feed.
    run_hints: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Keeps the chat index reporting to both feeds while the host lives.
    _chat_changes: aiden_chats::store::Subscription,
    /// The identity being served, refreshed by a running listener.
    current_tls: Arc<Mutex<TlsIdentity>>,
    /// Options it was opened with.
    pub options: HostOptions,
    /// Closes every stream and connection.
    pub shutdown: CancellationToken,
    /// Keeps the triage early wake subscribed to the run book while the host lives.
    _triage_wake: aiden_chats::store::Subscription,
    _lease: ProfileLease,
}

/// Refuses a profile Electron has open (a live `SingletonLock` naming another process).
pub fn refuse_if_desktop_running(user_data: &Path, probe: &dyn HostProbe) -> Result<(), HostOpenError> {
    match aiden_profile::probe(user_data, probe) {
        Ok(LockOwner::Live { pid }) if pid != probe.pid() => Err(HostOpenError::DesktopRunning { pid }),
        _ => Ok(()),
    }
}

fn failed(error: impl std::fmt::Display) -> HostOpenError {
    HostOpenError::Failed(error.to_string())
}

impl Host {
    /// Opens the profile. Runs on a tokio runtime.
    pub async fn open(options: HostOptions) -> Result<Self, HostOpenError> {
        refuse_if_desktop_running(&options.user_data, options.host_probe.as_ref())?;
        let lease = ProfileLease::acquire(&options.user_data).map_err(|error| match error {
            LeaseError::Held => HostOpenError::LeaseHeld,
            LeaseError::Io(error) => failed(error),
        })?;
        // Electron may have started between the probe and the lease.
        refuse_if_desktop_running(&options.user_data, options.host_probe.as_ref())?;

        let clock = Arc::clone(&options.clock);
        let ids = Arc::clone(&options.ids);
        let roots = ConfigRoots {
            portable: options.config_dir.clone(),
            user_data: options.user_data.clone(),
            home: options.home.clone(),
        };
        let hooks = StoreHooks { clock: Some(clock.clone()), ids: Some(ids.clone()), ..StoreHooks::default() };
        let stores = Arc::new(PortableConfigStores::new(roots, hooks));
        // `ensureMigrated` + `ensureSeeded` (config-store-core.ts) before anything reads the
        // profile. The server has no provider key store, so legacy key re-homing waits for the
        // desktop app; a deferred migration leaves the profile read-only.
        let config_store = Arc::new(aiden_settings_service::ConfigStore::new_shared(
            stores.clone(),
            Arc::new(aiden_settings_service::NoSecrets),
        ));
        config_store.ensure_seeded();
        // `recoverRunningJobs` at launch: an adopted job's note promises "Aiden stops them when it
        // next starts", so the server reaps leftover groups exactly as the desktop does.
        aiden_chat_orchestration::follow_through::recover_running_jobs(&options.user_data);
        // Electron creates `chats/` at startup; a profile the server opens first may lack it.
        std::fs::create_dir_all(options.user_data.join("chats")).map_err(failed)?;
        crate::step_recaps::install();
        let store = Arc::new(ChatStore::new(
            options.user_data.join("chats"),
            ChatStoreOptions {
                clock: Some(clock.clone()),
                ids: Some(ids.clone()),
                // Deletes and clears remove unused picture files after two minutes
                // (main/services/chat-store.ts); one sweep also runs after startup.
                image_sweep_delay_ms: Some(aiden_chats::sweeper::APP_IMAGE_SWEEP_DELAY_MS),
                ..ChatStoreOptions::default()
            },
        ));
        store.schedule_image_sweep();

        let random = Arc::clone(&options.random);
        let default_port = aiden_remote_host::lan_ports::default_lan_port(options.profile);
        let default = create_default_state(
            &mut |size| random.bytes(size).unwrap_or_else(|_| vec![0; size]),
            Some(&options.computer_name),
            Some(default_port),
        )
        .map_err(|e| failed(e.to_string()))?;
        let storage = Arc::new(DataStoreStateStorage::production(&options.user_data, &default, &options.computer_name));
        let state_deps: Arc<dyn StateDependencies> = options.state_deps.clone().unwrap_or_else(|| {
            Arc::new(SystemStateDependencies { clock: clock.clone(), random: Arc::clone(&options.random) })
        });
        let registry =
            Arc::new(StateRegistry::new(storage, state_deps, Arc::new(aiden_remote_server::devices::NoBots)));
        let document = registry.snapshot().await.map_err(|e| failed(e.to_string()))?;

        let identity_clock = options.identity_clock.clone().unwrap_or_else(|| clock.clone());
        let tls = load_or_create_tls_identity(&TlsIdentityOptions::new(
            &options.user_data.join(IDENTITY_DIR),
            &options.certificate_hostnames,
            identity_clock.now_ms(),
        ))
        .map_err(failed)?;

        // Agent Skills: the config store (one store per process, seeded above), the workspace
        // records and filesystem discovery.
        let skills_config = config_store.clone();
        let skill_workspace_stores = stores.clone();
        let skill_settings_config = config_store.clone();
        let host_skills = aiden_skills::HostSkills::new(
            aiden_skills::SkillHostSources::new(
                {
                    let config = skills_config.clone();
                    move || {
                        config
                            .list_skills()
                            .unwrap_or_default()
                            .iter()
                            .filter_map(aiden_skills::configured_skill_from_value)
                            .collect()
                    }
                },
                move |id| {
                    skill_workspace_stores
                        .list_workspaces()
                        .ok()?
                        .into_iter()
                        .find(|workspace| workspace.get("id").and_then(aiden_json::Value::as_str) == Some(id))
                        .and_then(|workspace| aiden_skills::registry_workspace_from_value(&workspace))
                },
                move || {
                    let settings = skill_settings_config.get_settings().ok().map(aiden_json::Value::Object);
                    aiden_skills::skills_enabled_from_settings(settings.as_ref())
                },
            )
            .with_home(options.home.clone())
            // `aidenConfigDir()`: global `.aiden` skills follow `AIDEN_CONFIG_DIR`.
            .with_aiden_dir(options.config_dir.clone())
            .with_clock(clock.clone()),
        )
        .ok()
        .map(Arc::new);
        let now_clock = clock.clone();
        let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || now_clock.now_ms());
        let pairing = Arc::new(PairingService::new(
            &document.instance_id,
            registry.clone(),
            PairingDependencies { now: now.clone(), random: Arc::clone(&options.random) },
            {
                let name = document.display_name.clone();
                aiden_remote_server::devices::pairing_hooks(
                    aiden_remote_server::devices::HostSupport {
                        stream_replay: true,
                        bots: false,
                        skills: host_skills.is_some(),
                        // The stream service below always has the question responder.
                        questions: true,
                    },
                    Arc::new(move || name.clone()),
                )
            },
        ));

        // Turns over the chat orchestration.
        let effects = Arc::new(aiden_agent_runtime::effects::EffectStore::open(&options.user_data, clock.clone()));
        effects.initialize().map_err(failed)?;
        let providers = ProviderBook::new(stores.clone());
        let workspaces = Arc::new(Workspaces { stores: stores.clone() });
        let host_skills_for_chats = host_skills.clone();
        let folders = Arc::new(Mutex::default());
        let sessions = Arc::new(Sessions::new(options.user_data.clone(), clock.clone(), ids.clone()));
        // `reconcileChatScopedStores(chatStore, [piRuntimeEffectStore, piCompactionSessionStore])`:
        // journals and tool effects of chats the index no longer holds go before any turn runs.
        // The journal store drives its own runtime, so this runs off any caller's runtime.
        let reconciled = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    aiden_chats::startup::reconcile_chat_scoped_stores(
                        &store,
                        &[&ScopedEffects(&effects), &ScopedSessions(&sessions)],
                    )
                    .map(drop)
                    .map_err(|error| error.to_string())
                })
                .join()
                .unwrap_or_else(|_| Err("the reconciliation panicked".to_owned()))
        });
        if let Err(error) = reconciled {
            eprintln!("aiden-server: startup chat reconciliation did not finish: {error}");
        }
        // `chatDeletionGate`: closes turn admission and forks while a chat is deleted.
        let deletion = Arc::new(aiden_chats::deletion::ChatDeletionGate::new());
        // `hostRunRegistry`'s Remote journal: every phone run this host starts is observable
        // through `/runs/*` and the progress channel.
        let run_journal: Arc<RemoteRunRegistry> = Arc::new(RemoteRunRegistry::new(HostRunOptions::new({
            let clock = clock.clone();
            Arc::new(move || clock.now_ms() as f64)
        })));
        let run_records = RunRecorders::journal_only(Arc::clone(&run_journal));
        let progress_events = Arc::new(ChatProgressEvents::new());
        let book = TurnBook::new(store.clone(), clock.clone(), ids.clone());
        book.attach_run_records(run_records.clone(), Arc::clone(&progress_events));
        let turns = Arc::new(Turns::new(book.clone(), sessions.clone(), Arc::clone(&folders), workspaces.clone()));
        // `ask_user_question` over the Remote stream and the remote turn's tool refusal.
        let server_extensions = crate::extensions::ServerExtensions::new();
        turns.set_extensions(server_extensions.clone());
        let limits = Limits::open(&options.user_data, stores.clone(), clock.clone(), ids.clone());
        let runtime = PiRuntime::new(clock.clone(), providers.clone());
        // `createCliMcpPool`: `aiden serve` reads its own `<agentDir>/aiden-mcp.json` (written by
        // `aiden mcp add`), never the desktop's Connectors list, and starts nothing until a turn.
        let mcp_store = stores.roots().portable.join("aiden-mcp.json");
        let mcp = Arc::new(
            aiden_chat_orchestration::mcp::McpManager::new(
                Arc::new(move || cli_mcp_servers(&mcp_store)),
                options.user_data.join("mcp-stdio-approvals.json"),
                aiden_core::EnvSnapshot::from_pairs(options.child_env.clone()),
                clock.clone(),
            )
            .with_cli_config_launches(),
        );
        let credential_snapshot = {
            let safe_config = Arc::clone(&config_store);
            let read_stores = Arc::clone(&stores);
            let reload_stores = Arc::clone(&stores);
            let mcp_for_reconcile = Arc::clone(&mcp);
            let reload = Arc::new(aiden_config::LastSafeSnapshotReload::new(
                move || safe_config.portable_config_safe_for_credential_reconciliation(false).unwrap_or(false),
                move || {
                    read_stores
                        .portable
                        .load()
                        .map(|doc| {
                            aiden_chat_orchestration::mcp::load_mcp_servers_from_value(&doc)
                                .into_iter()
                                .map(|s| s.to_value())
                                .collect::<Vec<aiden_json::Value>>()
                        })
                        .unwrap_or_default()
                },
                move || reload_stores.portable.reload().unwrap_or(false),
                move |previous: &Vec<aiden_json::Value>, current: &Vec<aiden_json::Value>| {
                    let prev: Vec<aiden_mcp::server::McpServer> =
                        previous.iter().map(aiden_mcp::server::McpServer::from_value).collect();
                    let curr: Vec<aiden_mcp::server::McpServer> =
                        current.iter().map(aiden_mcp::server::McpServer::from_value).collect();
                    for before in &prev {
                        let after = curr.iter().find(|s| s.id == before.id);
                        if after.is_none_or(|a| a != before) {
                            mcp_for_reconcile.disconnect(&before.id);
                        }
                    }
                },
            ));
            let snapshot = Arc::new(aiden_config::credential_snapshot::PortableCredentialSnapshot::new());
            snapshot.set_listener(move || {
                reload
                    .sync_current()
                    .map_err(|error| aiden_config::credential_snapshot::CredentialSnapshotError(error.to_string()))
            });
            drop(snapshot.sync());
            snapshot
        };
        let tools =
            Arc::new(WorkspaceTools {
                folders: Arc::clone(&folders),
                env: options.child_env.clone(),
                clock: clock.clone(),
                skills: host_skills.clone(),
                chat_workspace: Some({
                    let store = store.clone();
                    Arc::new(move |chat_id: &str| {
                        store.get(chat_id).ok().flatten().and_then(|chat| {
                            chat.get("workspaceId").and_then(aiden_json::Value::as_str).map(str::to_owned)
                        })
                    })
                }),
                background_jobs: Some(Arc::new(aiden_chat_orchestration::background_jobs::BackgroundJobs::new(
                    options.user_data.clone(),
                ))),
                stores: Arc::clone(&stores),
                mcp: Some(Arc::clone(&mcp)),
            });
        let skills_settings = Arc::clone(&config_store);
        let prompt = Prompt {
            folders: Arc::clone(&folders),
            tools: Arc::clone(&tools),
            workspaces: workspaces.clone(),
            memory: Some(Arc::new(ServerMemoryFacts::new(&options.config_dir, clock.clone()))),
            stable_heads: runtime.stable_heads(),
            skills: host_skills,
            extensions: Some(server_extensions.clone()),
            user_data: options.user_data.clone(),
            config_dir: options.config_dir.clone(),
            clock: clock.clone(),
            skills_enabled: Some(Arc::new(move || {
                let document =
                    skills_settings.get_settings().ok().map(|settings| aiden_json::json!({ "settings": settings }));
                aiden_skills::skills_enabled_from_settings(document.as_ref())
            })),
            git_branch: Some(crate::runtime::git_branch_lookup(options.child_env.clone(), clock.clone())),
        };
        // NOTE R-hooksgoals: `initializeHookService` before the first turn; the person's hooks run
        // on this host's chat turns like the desktop's (`aiden serve` daemon parity).
        let hooks_root = options.user_data.join("hooks");
        aiden_tools::coding::add_protected_agent_config_roots(std::slice::from_ref(&hooks_root));
        let hooks = aiden_hooks::HookService::new(aiden_hooks::HookServiceDeps::new(hooks_root, options.home.clone()));
        if let Err(error) = hooks.load().await {
            eprintln!("aiden-server: hooks could not be loaded: {error}");
        }
        let chat_hooks = aiden_chat_orchestration::service::workspace_chat_hooks_factory(
            hooks.clone(),
            options.home.to_string_lossy().into_owned(),
            {
                let folders = Arc::clone(&folders);
                Arc::new(move |chat_id: &str| {
                    folders
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(chat_id)
                        .map(|(_, folder)| folder.to_string_lossy().into_owned())
                })
            },
        );
        let service = GenerationService::new(ServiceDeps {
            runtime: Arc::new(runtime),
            models: Arc::new(providers.clone()),
            tools,
            prompts: Arc::new(prompt),
            approvals: Arc::new(AskPolicy { folders: Arc::clone(&folders) }),
            rules: Some(Arc::new(open_rule_book(options.user_data.clone(), clock.clone(), ids.clone()))),
            limits: Arc::new(limits.clone()),
            usage: None,
            spending: None,
            sessions: sessions.clone(),
            sink: book.clone(),
            provider_retry: ProviderRetry::default(),
            show_local_model_reasoning: None,
            clock: clock.clone(),
            ids: ids.clone(),
        })
        .with_usage_recorder(Arc::new(ServerUsageRecorder {
            usage: limits.usage.clone(),
            providers: providers.clone(),
        }))
        .with_effect_store(effects.clone())
        .with_chat_store(store.clone())
        .with_is_chat_deleting({
            let deletion = Arc::clone(&deletion);
            Arc::new(move |chat_id: &str| deletion.is_deleting(chat_id))
        })
        .with_chat_hooks(chat_hooks);
        let commands = service.start();
        turns.attach(service, commands);

        let cancel_turns = turns.clone();
        let approve_turns = turns.clone();
        let submit_turns = turns.clone();
        let mut stream_options = StreamOptions::new(
            now.clone(),
            Arc::new(move |stream, owner| cancel_turns.cancel(stream, owner)),
            Arc::new(move |approval, decision, owner, scope| approve_turns.approve(approval, decision, owner, scope)),
        );
        stream_options.submit_input =
            Some(aiden_remote_server::turn_input::submit_input(Arc::new(move || submit_turns.service())));
        stream_options.respond_question = Some({
            let extensions = server_extensions.clone();
            Arc::new(move |prompt_id, response, owner| extensions.respond_question(prompt_id, response, owner))
        });
        stream_options.on_persistence_error = Some(Arc::new(|error| {
            eprintln!("aiden: Could not persist the remote stream journal. {error}");
        }));
        let operations = crate::remote_extensions::saved_operations(&options).map_err(failed)?;
        let journal = StreamJournal::new(DESKTOP_JOURNAL_FILE, &options.user_data);
        stream_options.restore_from(journal, &registry, &operations).await.map_err(|e| failed(e.to_string()))?;
        let streams = StreamService::new(stream_options).map_err(|e| failed(e.to_string()))?;
        // `/runs/*` over this host's run journal: a paired desktop observes and controls the
        // phone runs this server starts; the controls are host authority (the same cancellation
        // and approval paths the phone's own Stop and cards use).
        let run_service = Arc::new(HostRunService::new(HostRunServiceOptions {
            registry: Arc::clone(&run_journal),
            controls: HostRunControls {
                cancel: {
                    let turns = Arc::clone(&turns);
                    Arc::new(move |run_id: &str| turns.cancel_host_run(run_id))
                },
                approve: {
                    let streams = streams.clone();
                    Arc::new(
                        move |_run_id: &str, chat_id: &str, approval_id: &str, allow: bool, scope: Option<aiden_shared::tool_approval_scope::ToolApprovalScope>| {
                            let decision = if allow {
                                aiden_remote_proto::dto::ApprovalDecision::Allow
                            } else {
                                aiden_remote_proto::dto::ApprovalDecision::Deny
                            };
                            let scope = match scope {
                                Some(aiden_shared::tool_approval_scope::ToolApprovalScope::Chat) => {
                                    Some(aiden_remote_proto::dto::ApprovalScope::Chat)
                                }
                                Some(aiden_shared::tool_approval_scope::ToolApprovalScope::Always) => {
                                    Some(aiden_remote_proto::dto::ApprovalScope::Always)
                                }
                                _ => None,
                            };
                            streams.respond_approval_from_host(chat_id, approval_id, decision, scope)
                        },
                    )
                },
                answer: {
                    let extensions = Arc::clone(&server_extensions);
                    let turns = Arc::clone(&turns);
                    Arc::new(move |run_id: &str, _chat_id: &str, prompt_id: &str, response: &aiden_json::Value| {
                        let owner = turns.owner_document_for_run(run_id);
                        if extensions.respond_question_value(prompt_id, response, &owner) {
                            AskOutcome::Answered
                        } else {
                            AskOutcome::Rejected
                        }
                    })
                },
                admit_input: {
                    let turns = Arc::clone(&turns);
                    Arc::new(move |stream_id: &str, chat_id: &str, mode: RunInputMode, text: &str| {
                        let owner_document_id = turns.owner_document_for_run(stream_id);
                        let service = turns.service();
                        let input = aiden_remote_host::streams::StreamInput {
                            stream_id: stream_id.to_owned(),
                            chat_id: chat_id.to_owned(),
                            mode: match mode {
                                RunInputMode::Steer => aiden_remote_proto::dto::RunInputMode::Steer,
                                RunInputMode::Queue => aiden_remote_proto::dto::RunInputMode::Queue,
                            },
                            text: text.to_owned(),
                            owner_document_id,
                            from_lead_chat: false,
                        };
                        Box::pin(async move {
                            let result = aiden_remote_server::turn_input::admit_stream_input(service, &input)
                                .await
                                .map_err(|_| aiden_remote_host::HostError::msg("The run input outcome is unknown."))?;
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
                    })
                },
            },
            now: {
                let clock = clock.clone();
                Arc::new(move || clock.now_ms() as f64)
            },
            idempotency_ttl_ms: 600_000.0,
        }));
        // The progress projection over this host's chats; `aiden serve` has no durable todo
        // extension, so an idle chat's task read is honestly unavailable.
        let progress_service = Arc::new(ChatProgressService::new(
            ChatProgressPorts {
                instance_id: document.instance_id.clone(),
                authorize: {
                    let acquire: AcquireAuthorization = {
                        let registry = Arc::clone(&registry);
                        Arc::new(move |device_id: &str| {
                            registry
                                .acquire_device_authorization(device_id, false)
                                .map(|held| Box::new(move || drop(held)) as ReleaseAuthorization)
                                .map_err(|error| aiden_remote_host::HostError::msg(error.to_string()))
                        })
                    };
                    let device: DeviceLookup = {
                        let registry = Arc::clone(&registry);
                        Arc::new(move |device_id: &str| {
                            let registry = Arc::clone(&registry);
                            let device_id = device_id.to_owned();
                            Box::pin(async move {
                                let snapshot = registry
                                    .snapshot()
                                    .await
                                    .map_err(|error| aiden_remote_host::HostError::msg(error.to_string()))?;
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
                        let store = Arc::clone(&store);
                        Arc::new(move || {
                            let store = Arc::clone(&store);
                            Box::pin(async move {
                                let metadata = store
                                    .list_summary_metadata()
                                    .map_err(|error| aiden_remote_host::HostError::msg(error.to_string()))?;
                                Ok(metadata
                                    .iter()
                                    .map(aiden_remote_host::chat_progress_authorize::progress_chat_meta)
                                    .collect())
                            })
                                as aiden_remote_host::util::BoxFut<
                                    'static,
                                    aiden_remote_host::HostResult<
                                        Vec<aiden_remote_host::chat_progress_authorize::ProgressChatMeta>,
                                    >,
                                >
                        })
                    };
                    let read_chat = {
                        let store = Arc::clone(&store);
                        Arc::new(move |chat_id: String| {
                            let store = Arc::clone(&store);
                            Box::pin(async move {
                                let chat = store
                                    .get(&chat_id)
                                    .map_err(|error| aiden_remote_host::HostError::msg(error.to_string()))?;
                                Ok(chat.map(aiden_json::Value::Object))
                            })
                                as aiden_remote_host::util::BoxFut<
                                    'static,
                                    aiden_remote_host::HostResult<Option<aiden_json::Value>>,
                                >
                        })
                    };
                    let authorize_bot = Arc::new(|_device_id: String, _chat_id: String, _bot_id: String| {
                        Box::pin(async { Ok(false) })
                            as aiden_remote_host::util::BoxFut<'static, aiden_remote_host::HostResult<bool>>
                    });
                    let authorizer = Arc::new(ChatProgressAuthorizer::new(ChatProgressAuthorizePorts {
                        acquire_device_authorization: acquire,
                        device,
                        chat_metadata,
                        read_chat,
                        authorize_retained_bot_chat: authorize_bot,
                        events: Arc::clone(&progress_events),
                    }));
                    Arc::new(move |device_id: String, chat_id: String, capability| {
                        let authorizer = Arc::clone(&authorizer);
                        Box::pin(async move { authorizer.authorize(&device_id, &chat_id, capability).await })
                    })
                },
                app_controls_enabled: None,
                read_todo: Arc::new(|_chat_id: String| Box::pin(async { Ok(aiden_json::Value::Null) })),
                events: Arc::clone(&progress_events),
                now: {
                    let clock = clock.clone();
                    Arc::new(move || clock.now_ms() as f64)
                },
            },
            ids.uuid(),
        ));

        let uuid_ids = ids.clone();
        // A read marker or a triage change is not in the chat index; both feeds are built below.
        let inbox_changed: Arc<std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>> = Arc::default();
        let note_inbox = || {
            let changed = Arc::clone(&inbox_changed);
            move || {
                if let Some(changed) = changed.get() {
                    changed();
                }
            }
        };
        let (markers_changed, triage_changed) = (note_inbox(), note_inbox());
        let read_markers = Arc::new(aiden_chats::ChatReadMarkerStore::new(
            &options.user_data,
            Some(clock.clone()),
            Some(Arc::new(move |_| markers_changed())),
        ));
        let triage = Arc::new(aiden_chats::ChatTriageStore::new(
            &options.user_data,
            Some(clock.clone()),
            Some(Arc::new(move |_| triage_changed())),
        ));
        // Arm the snooze wake timer: a chat snoozed before the app closed clears on start, and
        // later snoozes wake on their own (main/services/chat-triage.ts start()).
        drop(triage.start());
        // A snoozed chat wakes early when one of its phone runs fails
        // (main/services/chat-triage-main.ts `wakeTriageOnAttention(hostRunRegistry, chatTriage)`).
        let triage_wake = aiden_chats::triage::wake_triage_on_attention(
            book.clone() as Arc<dyn aiden_chats::triage::AttentionRunSource>,
            triage.clone(),
        );
        let chats = Arc::new(
            ChatService::new(ChatServiceDeps {
                store: Arc::new(aiden_remote_server::chat_deletion::GatedChats::new(
                    store.clone(),
                    Arc::clone(&deletion),
                    {
                        let sessions = Arc::clone(&sessions);
                        let effects = Arc::clone(&effects);
                        // NOTE S-final2: `forgetDeletedChat` → `endChatWorkspaceSession`: a phone's
                        // delete runs the chat's SessionEnd hooks (never awaited; the deletion
                        // callback runs on a plain thread, so it enters this host's runtime).
                        let hook_service = hooks.clone();
                        let home = options.home.to_string_lossy().into_owned();
                        let runtime = tokio::runtime::Handle::current();
                        Arc::new(move |chat_id: &str| {
                            let _entered = runtime.enter();
                            let service = hook_service.clone();
                            aiden_hooks::end_workspace_chat_session(
                                chat_id,
                                &home,
                                Arc::new(move || {
                                    Arc::new(aiden_chat_orchestration::service::ServiceDispatcher(service.clone()))
                                        as Arc<dyn aiden_hooks::HookDispatcher>
                                }),
                                aiden_hooks::WorkspaceChatHookOptions {
                                    on_messages: Some(Arc::new(|lines: Vec<String>| {
                                        eprintln!(
                                            "aiden-server: SessionEnd hooks for a deleted chat: {}",
                                            lines.join("\n")
                                        );
                                    })),
                                },
                            );
                            if let Err(error) = sessions.delete_chat(chat_id) {
                                eprintln!("aiden-server: could not delete the chat's journal: {error}");
                            }
                            if let Err(error) = effects.delete_chat(chat_id) {
                                eprintln!("aiden-server: could not delete the chat's tool effects: {error}");
                            }
                        })
                    },
                )),
                streams: streams.clone(),
                models: Arc::new(models(&providers)),
                turns: turns.clone() as Arc<dyn TurnRunner>,
                now: now.clone(),
                random: Arc::clone(&options.random),
                uuid: Arc::new(move || uuid_ids.uuid()),
            })
            .map_err(|e| failed(e.to_string()))?
            .with_summary_sources(SummarySources {
                title_pending: Arc::new(|_: &str| false),
                active: Arc::new(std::collections::HashSet::new),
                approvals: Arc::new(std::collections::HashSet::new),
                inputs: Arc::new(std::collections::HashSet::new),
                run_times: Arc::new(|_: &str| None),
                markers: Some(read_markers),
                triage: Some(triage),
            })
            .with_forks(server_forks(
                store.clone(),
                turns.clone(),
                workspaces.clone(),
                Arc::clone(&deletion),
                sessions.clone(),
            ))
            .with_skills(server_chat_skills(host_skills_for_chats, registry.clone()))
            .with_question_prompts(device_question_prompts(registry.clone()))
            .with_device_is_outside_app(server_device_is_outside_app(registry.clone()))
            // `chat_message_sent` (`server-analytics.ts`): registry events only, and an outside
            // MCP app's messages are never counted.
            .with_analytics(server_chat_analytics(registry.clone(), workspaces.clone()))
            // Revision 64: a turn in a chat whose folder is gone is refused before it is stored,
            // and a device that negotiated Continue in a new chat may continue the chat elsewhere.
            .with_workspace_folder_refusal(server_workspace_folder_refusal(workspaces.clone()))
            .with_continue_in_new_chat(device_continue_in_new_chat(registry.clone()))
            .with_operations(&operations),
        );

        let shutdown = CancellationToken::new();
        let (mut extensions, host_feed, inbox_hints) =
            crate::remote_extensions::build(crate::remote_extensions::ServerRemoteDeps {
                stores: stores.clone(),
                ids: ids.clone(),
                clock: clock.clone(),
                operations,
                home: options.home.clone(),
                user_data: options.user_data.clone(),
                instance_id: document.instance_id.clone(),
                registry: Arc::clone(&registry),
                chats: Arc::clone(&chats),
                env: aiden_core::EnvSnapshot::from_pairs(options.child_env.clone()),
                now: now.clone(),
            })
            .map_err(failed)?;
        let chats_changed = || {
            let (feed, hints) = (Arc::clone(&host_feed), inbox_hints.clone());
            move || {
                feed.invalidate();
                hints.note_chats_changed();
            }
        };
        let chat_changes = store.on_index_changed(chats_changed());
        inbox_changed.set(Box::new(chats_changed())).ok();
        let run_hints = run_journal.on_change({
            let hints = inbox_hints.clone();
            Arc::new(move |summary, removed| hints.note_run_changed(&summary.chat_id, removed))
        });
        // Host runs (`/runs/*`) and the progress channel are served by every `aiden serve` host.
        extensions.host_runs = Some(Arc::clone(&run_service) as Arc<dyn HostRunsPort>);
        extensions.progress = vec![aiden_remote_proto::Capability::TasksRead];
        extensions.progress_port = Some(Arc::new(aiden_remote_server::progress_events_sse::ServiceProgressPort {
            service: Arc::clone(&progress_service),
        }));
        let display_name = document.display_name.clone();
        let mode = document.connection_mode.as_str().to_owned();
        let router = Arc::new(
            Router::new(RouterDeps {
                instance_id: document.instance_id.clone(),
                display_name: Arc::new(move || display_name.clone()),
                app_version: options.app_version.clone(),
                platform: Some(if cfg!(target_os = "macos") { "mac" } else { "linux" }.to_owned()),
                host_platform: if cfg!(target_os = "macos") { "darwin" } else { "linux" },
                host_kind: "server",
                connection_mode: Arc::new(move || mode.clone()),
                devices: registry.clone(),
                pairing: Some(pairing.clone()),
                chats: Some(chats.clone()),
                streams: Some(streams.clone()),
                workspaces: Some(workspaces),
                models: Some(Arc::new(models(&providers))),
                usage: Some(Arc::new(limits)),
                now,
                random: Arc::clone(&options.random),
                log: Arc::clone(&options.log),
                sse: options.sse,
                shutdown: shutdown.clone(),
            })
            .with_extensions(extensions),
        );
        let current_tls = Arc::new(Mutex::new(tls.clone()));
        Ok(Self {
            router,
            registry,
            host_runs: run_service,
            progress: progress_service,
            pairing,
            chats,
            turns,
            streams,
            effects,
            mcp,
            hooks,
            credential_snapshot,
            tls,
            host_feed,
            inbox_hints,
            run_hints: Mutex::new(Some(run_hints)),
            _chat_changes: chat_changes,
            current_tls,
            options,
            shutdown,
            _triage_wake: triage_wake,
            _lease: lease,
        })
    }

    /// The saved LAN port and whether it is committed.
    pub async fn saved_port(&self) -> Result<(u32, bool), HostOpenError> {
        let document = self.registry.snapshot().await.map_err(|e| failed(e.to_string()))?;
        Ok((document.lan_port, document.lan_port_committed))
    }

    /// Binds and serves. A committed port is used exactly (a phone pinned it, and a legacy odd
    /// or 65535 port stays restart-compatible); otherwise the profile's candidates are tried in
    /// order and the bound one is committed. `port` overrides both; `0` asks the OS (tests) and
    /// commits nothing. While serving, the identity is reloaded every `tls_refresh_interval`
    /// and a renewed leaf is served without a restart.
    pub async fn serve(&self, port: Option<u16>, bind: BindMode) -> Result<RunningServer, HostOpenError> {
        let identity = self.current_identity();
        let tls = TlsConfigCell::new(aiden_remote_tls::server_config(&identity).map_err(failed)?);
        let (saved, committed) = self.saved_port().await?;
        let candidates: Vec<u32> = match port {
            Some(port) => vec![u32::from(port)],
            None if committed => vec![saved],
            None => self.options.port_candidates.clone().unwrap_or_else(|| {
                aiden_remote_host::lan_ports::port_candidates_for_profile(self.options.profile, Some(i64::from(saved)))
            }),
        };
        let mut last_error = None;
        for candidate in candidates {
            let Ok(candidate) = u16::try_from(candidate) else { continue };
            let mut listener_options = ListenerOptions::new(candidate, tls.current());
            listener_options.tls = tls.clone();
            listener_options.bind = bind;
            match aiden_remote_server::server::bind(&listener_options).await {
                Ok(listener) => {
                    let running = aiden_remote_server::server::serve(self.router.clone(), listener, &listener_options)
                        .map_err(failed)?;
                    if candidate != 0
                        && port.is_none()
                        && !committed
                        && let Err(error) = self.registry.commit_lan_port(i64::from(candidate)).await
                    {
                        running.stop(Duration::ZERO).await;
                        return Err(failed(error.to_string()));
                    }
                    self.spawn_tls_refresh(tls);
                    return Ok(running);
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(HostOpenError::Failed(match last_error {
            Some(error) => format!("Aiden could not listen on the Remote port: {error}"),
            None => "Aiden could not listen on the Remote port.".to_owned(),
        }))
    }

    /// TS `publishBonjour` after the listener starts: announces `_aiden-agent._tcp` on the local
    /// network only when the saved connection mode is `lan` or `both`. Callers invoke it only from
    /// `aiden-server serve`, the person's explicit start; opening the host publishes nothing.
    pub async fn publish_discovery(
        &self,
        port: u16,
    ) -> Result<Option<aiden_remote_server::bonjour::BonjourRegistration>, HostOpenError> {
        use aiden_remote_server::bonjour;
        let document = self.registry.snapshot().await.map_err(|e| failed(e.to_string()))?;
        if !bonjour::publishes_on_lan(document.connection_mode.as_str()) {
            return Ok(None);
        }
        let hint = bonjour::discovery_hostname_hint(&self.options.endpoint_host);
        let record = bonjour::BonjourRecord::new(&document.instance_id, &document.display_name, port, hint.as_deref());
        bonjour::publish(&record).map(Some).map_err(|e| failed(e.to_string()))
    }

    /// The identity being served.
    pub fn current_identity(&self) -> TlsIdentity {
        self.current_tls.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// TS `refreshTlsIdentity` on an interval: reloads the identity (which reissues a leaf inside
    /// its renewal window, keeping the server key) and swaps a changed one into the listener.
    /// Ends with the host's shutdown, which [`Host::stop`] and [`RunningServer::stop`] cancel.
    fn spawn_tls_refresh(&self, cell: TlsConfigCell) {
        let current = Arc::clone(&self.current_tls);
        let directory = self.options.user_data.join(IDENTITY_DIR);
        let hostnames = self.options.certificate_hostnames.clone();
        let clock = self.options.identity_clock.clone().unwrap_or_else(|| Arc::clone(&self.options.clock));
        let interval = self.options.tls_refresh_interval.max(Duration::from_millis(1));
        let shutdown = self.shutdown.clone();
        let log = Arc::clone(&self.options.log);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    () = tokio::time::sleep(interval) => {}
                }
                let reloaded =
                    load_or_create_tls_identity(&TlsIdentityOptions::new(&directory, &hostnames, clock.now_ms()));
                let identity = match reloaded {
                    Ok(identity) => identity,
                    Err(_) => {
                        // The served leaf stays; the next tick retries. Paths stay out of logs.
                        log(&tls_refresh_failed());
                        continue;
                    }
                };
                let changed = {
                    let served = current.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    served.certificate_chain != identity.certificate_chain
                };
                if !changed {
                    continue;
                }
                match aiden_remote_tls::server_config(&identity) {
                    Ok(config) => {
                        cell.replace(config);
                        *current.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = identity;
                    }
                    Err(_) => log(&tls_refresh_failed()),
                }
            }
        });
    }

    /// The pairing endpoint for `port`.
    pub fn endpoint(&self, port: u16) -> String {
        format!("https://{}:{port}{}", self.options.endpoint_host, aiden_remote_proto::BASE_PATH)
    }

    /// Opens a pairing window: the QR payload and the manual code.
    pub fn begin_pairing(&self, port: u16) -> Result<(String, String, String), HostOpenError> {
        let endpoint = self.endpoint(port);
        let identity = self.current_identity();
        let pairing = self
            .pairing
            .begin(&endpoint, &identity.server_spki_sha256, PairingTransport::Lan)
            .map_err(|e| failed(e.to_string()))?;
        let payload = qr_payload(&pairing.bootstrap, &identity).map_err(failed)?;
        if let Err(error) = self.pairing.seal_manual_payload(&pairing.session_id, &payload) {
            self.pairing.close(Some(&pairing.session_id));
            return Err(failed(error.to_string()));
        }
        Ok((pairing.session_id, payload, pairing.manual_code))
    }

    /// Revokes `device_id` through the runtime revocation transaction: persists `revokedAt`
    /// first, drains active authorizations, cancels and removes its streams, and denies its
    /// pending approvals.
    pub async fn revoke_device(&self, device_id: &str) -> Result<bool, HostOpenError> {
        // Host-side subscriptions end with the device; no run is cancelled.
        let end_subscriptions = || {
            self.host_runs.revoke_device(device_id);
            self.progress.revoke_device(device_id);
            self.host_feed.revoke_device(device_id);
            self.inbox_hints.service().revoke_device(device_id);
        };
        end_subscriptions();
        struct NoopResource;
        impl aiden_remote_host::revocation::DeviceResource for NoopResource {
            fn revoke_device(&self, _device_id: &str) {}
        }
        let noop = NoopResource;
        let resources = aiden_remote_host::revocation::RevocationResources {
            state: &self.registry,
            streams: Some(&self.streams),
            // Its one-use attachment uploads (and uploads still waiting on a chat lookup) go too.
            chats: Some(&*self.chats),
            workspace_owners: &noop,
        };
        let revoked = aiden_remote_host::revocation::revoke_runtime_device(&resources, device_id)
            .await
            .map_err(|e| failed(e.to_string()));
        // A stream admitted while the revocation was being saved ends too.
        end_subscriptions();
        revoked
    }

    /// The desktop Remote Access manager over this open profile (TS `AidenRemoteService`): it
    /// serves this host's chats, streams, workspaces, models and usage, binds the LAN listener
    /// and its loopback companion only when Remote Access is enabled, and advertises through
    /// `bonjour`. Tailscale is [`aiden_remote_server::access::NoTailscale`] until v0.3.
    pub fn remote_access(
        &self,
        bonjour: Arc<dyn aiden_remote_server::access::BonjourPublisher>,
    ) -> aiden_remote_server::access::RemoteAccessService {
        use aiden_remote_server::access::{RemoteAccessOptions, RemoteAccessService, RemoteApi, ServedIdentity};
        let deps = self.router.deps();
        let hints = self.inbox_hints.clone();
        let streams = self.streams.clone();
        let api = RemoteApi {
            chats: deps.chats.clone(),
            streams: deps.streams.clone(),
            workspaces: deps.workspaces.clone(),
            models: deps.models.clone(),
            usage: deps.usage.clone(),
            settle: Some(Arc::new(move || {
                hints.service().disconnect_all();
                streams.save_before_stop()
            })),
        };
        let current = Arc::clone(&self.current_tls);
        let load_identity = Arc::new(move || {
            let identity = current.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            Box::pin(async move {
                let body: String =
                    identity.ca_certificate.lines().filter(|line| !line.starts_with("-----")).map(str::trim).collect();
                let der = base64::engine::general_purpose::STANDARD.decode(body).map_err(|e| e.to_string())?;
                Ok(ServedIdentity {
                    server_config: aiden_remote_tls::server_config(&identity).map_err(|e| e.to_string())?,
                    server_spki_sha256: identity.server_spki_sha256.clone(),
                    ca_certificate_der_base64: base64::engine::general_purpose::STANDARD.encode(der),
                })
            }) as aiden_remote_host::util::BoxFut<'static, Result<ServedIdentity, String>>
        });
        let clock = Arc::clone(&self.options.clock);
        RemoteAccessService::new(RemoteAccessOptions {
            state: Arc::clone(&self.registry),
            app_version: self.options.app_version.clone(),
            hostname: self.options.endpoint_host.clone(),
            platform: deps.platform.clone(),
            host_platform: deps.host_platform,
            host_kind: "desktop",
            load_identity,
            resolve_endpoint_pin: None,
            tailscale: Arc::new(aiden_remote_server::access::NoTailscale),
            bonjour,
            workspace_api: Some(aiden_remote_server::access::memoize_workspace_api(Arc::new(move |_| {
                let api = api.clone();
                Box::pin(async move { Ok(api) })
            }))),
            port_candidates: self.options.port_candidates.clone().map(|candidates| {
                Arc::new(move |_: u32| candidates.clone()) as Arc<dyn Fn(u32) -> Vec<u32> + Send + Sync>
            }),
            after_listener_bound: None,
            lan_bind: BindMode::Wildcard,
            now: Arc::new(move || clock.now_ms()),
            random: Arc::clone(&self.options.random),
            log: Arc::clone(&self.options.log),
            sse: self.options.sse,
        })
    }

    /// Stops admitting and drains.
    pub async fn stop(&self, running: RunningServer, drain: Duration) {
        self.shutdown.cancel();
        self.inbox_hints.service().close();
        if let Some(detach) = self.run_hints.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            detach();
        }
        self.turns.admission().release_all();
        running.stop(drain).await;
        self.streams.save_before_stop().await;
    }
}

/// `pairingQrPayload(bootstrap, "lan")`.
pub fn qr_payload(bootstrap: &aiden_json::Value, tls: &TlsIdentity) -> Result<String, String> {
    let body: String = tls.ca_certificate.lines().filter(|line| !line.starts_with("-----")).map(str::trim).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(body).map_err(|e| e.to_string())?;
    let payload = aiden_json::json!({
        "kind": "aiden-pairing-v1",
        "bootstrap": bootstrap.clone(),
        "trust": {
            "mode": "private-ca",
            "caCertificateDerBase64": base64::engine::general_purpose::STANDARD.encode(der).as_str(),
        },
    });
    let text = aiden_json::to_string(&payload);
    if text.len() > 4_096 {
        return Err("Aiden Remote pairing payload is too large.".to_owned());
    }
    Ok(text)
}

/// `chat-fork-v1` for this host (`createCliChatForks` in `packages/cli/src/daemon-forks.ts`):
/// the store copies the visible history through the cut, a chat with an admitted turn is
/// busy, and the source's workspace must still be in the catalog. The fork keeps the source's
/// Pi journal through the cut (`piCompactionSessionStore.forkChat`), so its first turn reuses the
/// frozen chat head and the prompt cache; a source with no provable boundary falls back to the
/// copied history. This host has no workspace mutation gate, so the admission holds nothing.
fn server_forks(
    store: Arc<ChatStore>,
    turns: Arc<Turns>,
    workspaces: Arc<Workspaces>,
    deletion: Arc<aiden_chats::deletion::ChatDeletionGate>,
    sessions: Arc<Sessions>,
) -> aiden_remote_server::chats::ForkDeps {
    use aiden_remote_host::ports::WorkspacesPort as _;
    aiden_remote_server::chats::ForkDeps {
        service: Arc::new(
            aiden_remote_server::chats::StoreForks::new(
                store,
                // Holding the deletion gate closes turn admission while the source is copied.
                Arc::new(move |chat_id: &str| {
                    !deletion.is_deleting(chat_id) && !turns.admission().is_admitted(chat_id)
                }),
                {
                    let workspaces = Arc::clone(&workspaces);
                    Arc::new(move |workspace_id: &str| matches!(workspaces.get(workspace_id), Ok(Some(_))))
                },
            )
            .with_journal(Arc::new(aiden_chat_orchestration::fork_journal::StoreForkJournal::new(sessions.pi_store())))
            // Revision 64: a fork may continue a chat whose folder is gone in another workspace.
            .with_continue(server_workspace_folder_missing(workspaces)),
        ),
        admit_workspace: Arc::new(|_: &str| aiden_remote_server::chats::WorkspaceAdmission {
            is_aborted: Box::new(|| false),
            release: Box::new(|| {}),
        }),
        // `createCliChatForks` has no `startSummary`: `aiden serve` does not summarize forks.
        summaries: None,
    }
}

/// `workspaceFolderRefusal(workspaceId)` for `aiden serve`: the path-free sentence a phone's
/// refused turn hears (revision 64), and the reason (`folder_missing`/`worktree_missing`).
fn server_workspace_folder_refusal(
    workspaces: Arc<Workspaces>,
) -> aiden_remote_server::chats::WorkspaceFolderRefusalPort {
    Arc::new(move |workspace_id: &str| {
        use aiden_memory::MemoryPolicyReader as _;
        let refusal = workspaces.workspace(workspace_id).and_then(|record| {
            aiden_remote_server::chats::workspace_folder_remote_refusal(
                &record,
                aiden_remote_server::chats::WorkspaceFolderRefusalHost::Server,
            )
        });
        Box::pin(async move { refusal })
    })
}

/// `workspaceFolderMissing(workspaceId)`: the workspace's checked folder is gone.
fn server_workspace_folder_missing(workspaces: Arc<Workspaces>) -> aiden_remote_server::chats::WorkspaceFolderMissing {
    Arc::new(move |workspace_id: &str| {
        use aiden_memory::MemoryPolicyReader as _;
        workspaces
            .workspace(workspace_id)
            .is_some_and(|record| aiden_remote_server::chats::workspace_folder_missing(&record))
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

/// `chat_message_sent` on `aiden serve` (`packages/cli/src/remote-chats.ts` and
/// `server-analytics.ts`): the same registry event the desktop sends, never a Bot, a lead chat or
/// an outside MCP app.
fn server_device_is_outside_app(registry: Arc<StateRegistry>) -> aiden_remote_server::chats::AsyncFlagLookup {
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

fn server_chat_analytics(
    registry: Arc<StateRegistry>,
    workspaces: Arc<Workspaces>,
) -> aiden_remote_server::chats::ChatAnalytics {
    let flag = |read: &'static str| {
        let registry = Arc::clone(&registry);
        Arc::new(move |device_id: &str| {
            let registry = Arc::clone(&registry);
            let device_id = device_id.to_owned();
            Box::pin(async move {
                let Ok(document) = registry.snapshot().await else { return read == "reports" };
                let device = document.devices.iter().find(|device| device.id == device_id);
                match read {
                    // `device.type !== "agent"`.
                    "reports" => device.is_some_and(|device| device.device_type != DeviceType::Agent),
                    // `device.type === "mac" || device.type === "linux"`.
                    _ => device.is_some_and(|device| matches!(device.device_type, DeviceType::Mac | DeviceType::Linux)),
                }
            }) as aiden_remote_host::util::BoxFut<'static, bool>
        }) as aiden_remote_server::chats::AsyncFlagLookup
    };
    aiden_remote_server::chats::ChatAnalytics {
        device_reports: Some(flag("reports")),
        device_is_peer: Some(flag("peer")),
        is_folder_workspace: Some(Arc::new(move |workspace_id: &str| {
            use aiden_memory::MemoryPolicyReader as _;
            let in_workspace = workspaces
                .workspace(workspace_id)
                .is_some_and(|record| record.get("noWorkspace").and_then(aiden_json::Value::as_bool) != Some(true));
            Box::pin(async move { in_workspace })
        })),
        sink: Some(Arc::new(|facts: aiden_remote_server::chats::SentMessageFacts| {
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
        skill: None,
    }
}

/// Chat skills for phones (`chat-skills-v1`, `skills:invoke`): the registry's catalog and fresh
/// resolver, and the device's negotiated grant read from the remote state. Unwired (no catalog)
/// when the registry could not be built.
fn server_chat_skills(
    skills: Option<Arc<aiden_skills::HostSkills>>,
    registry: Arc<StateRegistry>,
) -> aiden_remote_server::chats::ChatSkills {
    let Some(skills) = skills else { return aiden_remote_server::chats::ChatSkills::default() };
    let catalog_skills = Arc::clone(&skills);
    aiden_remote_server::chats::ChatSkills {
        device_supports: Some(Arc::new(move |device_id: &str| {
            let registry = Arc::clone(&registry);
            let device_id = device_id.to_owned();
            Box::pin(async move {
                registry.device_has_capability(&device_id, aiden_remote_proto::Capability::SkillsInvoke).await
            })
        })),
        catalog: Some(Arc::new(move |workspace_id: &str| {
            let listed = catalog_skills.catalog(workspace_id);
            Box::pin(async move { listed })
        })),
        // Bots are v0.5: no Bot chat reaches a skill catalog here.
        bot_catalog: None,
        resolve: Some(skills.resolver()),
        gate: aiden_skills::workspace_mutation_gate(),
    }
}

/// `createCliMcpPool.listServers`: the servers in `aiden-mcp.json`, without retired (SSE)
/// entries or Mac app connectors (those are set up in Aiden Agent on a Mac). A file that cannot
/// be read as a list of valid servers yields none, as `aiden serve` then registers no MCP tools.
fn cli_mcp_servers(path: &std::path::Path) -> Vec<aiden_mcp::server::McpServer> {
    if !path.parent().is_some_and(crate::serve_parity::mcp_and_oauth::mcp_files_ready) {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let Ok(document) = aiden_json::parse(&text) else { return Vec::new() };
    let Some(entries) = aiden_config::without_retired_mcp_servers(&document).as_array().cloned() else {
        return Vec::new();
    };
    let mut servers = Vec::new();
    for entry in &entries {
        // `validateMcpServer`: provider approvals from Aiden Agent do not apply to the CLI.
        if entry.get("authProvider").is_some() {
            return Vec::new();
        }
        let server = aiden_mcp::server::McpServer::from_value(entry);
        if server.id.is_empty() {
            return Vec::new();
        }
        let mac_app = server
            .preset_id
            .as_deref()
            .and_then(aiden_mcp::presets::get_mcp_preset)
            .is_some_and(|preset| preset.transport() == "stdio");
        if !mac_app {
            servers.push(server);
        }
    }
    let unique: std::collections::HashSet<&str> = servers.iter().map(|server| server.id.as_str()).collect();
    if servers.len() > 32 || unique.len() != servers.len() {
        return Vec::new();
    }
    servers
}

/// `piRuntimeEffectStore` as a [`aiden_chats::startup::ChatScopedStore`].
struct ScopedEffects<'a>(&'a aiden_agent_runtime::effects::EffectStore);

impl aiden_chats::startup::ChatScopedStore for ScopedEffects<'_> {
    fn reconcile_chats(&self, valid_chat_ids: &std::collections::BTreeSet<String>) -> Result<(), String> {
        self.0.reconcile_chats(valid_chat_ids).map_err(|error| error.to_string())
    }
}

/// `piCompactionSessionStore` as a [`aiden_chats::startup::ChatScopedStore`].
struct ScopedSessions<'a>(&'a Sessions);

impl aiden_chats::startup::ChatScopedStore for ScopedSessions<'_> {
    fn reconcile_chats(&self, valid_chat_ids: &std::collections::BTreeSet<String>) -> Result<(), String> {
        self.0.reconcile_chats(valid_chat_ids)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use super::*;

    struct NoHostProbe;
    impl HostProbe for NoHostProbe {
        fn pid(&self) -> u32 {
            1
        }
        fn hostname(&self) -> String {
            "localhost".to_owned()
        }
        fn is_alive(&self, _pid: u32) -> bool {
            false
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn host_open_installs_portable_credential_snapshot_listener() {
        let dir = tempfile::TempDir::new().unwrap();
        let user_data = dir.path().join("userData");
        let config_dir = dir.path().join("aiden");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&user_data).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let options = HostOptions {
            user_data,
            config_dir,
            home,
            profile: RuntimeProfileId::Development,
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::RandomIds),
            random: Arc::new(aiden_remote_crypto::OsRandom),
            state_deps: None,
            host_probe: Arc::new(NoHostProbe),
            endpoint_host: "aiden-test.local".to_owned(),
            certificate_hostnames: vec!["aiden-test".to_owned()],
            computer_name: "Aiden Test".to_owned(),
            app_version: "0.1.0".to_owned(),
            child_env: vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
            sse: SseTiming::default(),
            log: Arc::new(|_| {}),
            identity_clock: None,
            tls_refresh_interval: TLS_REFRESH_INTERVAL,
            port_candidates: None,
        };
        let host = Host::open(options).await.expect("open server host");
        host.credential_snapshot.sync().expect("installed snapshot listener syncs");
        let value = host
            .credential_snapshot
            .mutate_and_sync::<_, aiden_config::credential_snapshot::CredentialSnapshotError>(|| Ok("ok"))
            .expect("mutate_and_sync runs through installed listener");
        assert_eq!(value, "ok");
    }
}
