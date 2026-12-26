//! Core Bot runtime mounted into `aiden-desktop`.
//!
//! Enforces every security, lifecycle, storage, model, tool, extension, browser, routine, and
//! live-projection invariant from Wave H1/H2:
//! - Calls `install_bot_protected_roots` AND `aiden_tools::coding::set_protected_agent_config_roots`
//!   before any Bot turn runs.
//! - Shares ONE cloned `BotMutationGate` and ONE `Arc<AsyncBotMutationGate>` across
//!   `BotApplicationService`, `BotHandlers`, and Remote Access.
//! - Opens routines with `ScheduleStore::from_real_at_dir` so run details survive quit.
//! - Opens Bot sessions through `BotSessionService` / `BotHarnessHost`,
//!   NEVER `BotExecutionSession`. They are Pi Durable files the Electron app opens too.
//! - Builds Bot models with `create_bot_runtime_models()`, registers `BotModelRuntime` via
//!   `BotModelSpec::new` (stripping OpenRouter attribution headers), implements
//!   `BotModelStream::generate_streaming` for live partial text, and calls `forget(bot_id)` on delete.
//! - Mounts `AidenBrowserBotService::with_live_browser(...)` backed by `Services::browser`.
//! - Builds tools with `create_bot_tool_assembly(...)` + `suggest_connection_candidate(...)` +
//!   `aiden-bot-computers` (`BotComputerTool` / `BotComputerShellTool`), and builds extension
//!   config exclusively via `BotExtensionRuntimeConfig::for_assembly(...)` +
//!   `install_bot_extension_runtime(...)` + `handle.refresh()`.
//! - Shares ONE `LegacyChatWorkHost` between ordinary chat streaming and Bot pause steps.
//! - Mounts `SessionBotLiveProjection` (`create_session_live_projection` + `wire_bot_live_turn_intents`
//!   holding the disposer for teardown).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use super::hooks::{approval_mode, prompt_rules};
use super::learning::{bot_can_schedule, memory_tool_options};
use super::pending_changes::PendingChanges;
use super::remote_lists::RemoteBotFeed;
use super::starter::SharedBotStarter;
use super::startup::BotStartup;
use super::tools::RuntimeMemoryAccess;
use aiden_approvals::approval_mode::ApprovalMode;
use aiden_approvals::rules::ToolApprovalRuleBook;
use aiden_bot_computers::types::BotComputerStopReason;
use aiden_bot_handlers::AsyncBotMutationGate;
use aiden_bot_routine_events::composio_calendar_read_check::{
    ComposioCalendarReadCheckPublicResult, public_composio_calendar_read_check_result,
};
use aiden_bot_routine_events::connector_watch_composio_probe::{
    ComposioWatchProbeResult, public_composio_watch_probe_result,
};
use aiden_bot_routine_events::store::{
    BotEventRoutineStore, BotEventRoutineStoreOptions, create_bot_event_routine_store,
};
use aiden_bot_routine_events::url_watch_authority::{CapabilityUrlWatchPersistence, create_bot_url_watch_authority};
use aiden_bot_runtime::bot_allow_list::{BotAllowList, BotAllowListDeps, BotAllowedEntry, create_bot_allow_list};
use aiden_bot_runtime::bot_app_adapters::{
    BOT_SERVICE_DIRECTORY, BotStoreAdapter, ChatStoreAdapter, FileLegacyTranscriptWipeAdapter,
    FileMigrationSealAdapter, LifecycleJournalAdapter, ManagedWorkspaceAdapter,
};
use aiden_bot_runtime::bot_approval_tallies::BotApprovalTallies;
use aiden_bot_runtime::bot_approvals::{BotApprovals, BotApprovalsOptions, create_bot_approvals};
use aiden_bot_runtime::bot_browser_service::AidenBrowserBotService;
use aiden_bot_runtime::bot_computer_handoff::BotComputerHandoffOpener;
use aiden_bot_runtime::bot_execution::{
    BotExecutionCompactionConfig, BotExecutionPort, BotExecutionService, BotExecutionServiceOptions,
    BotSubagentReplyClocks, bot_execution_runtime, create_bot_execution_service,
};
use aiden_bot_runtime::bot_execution_scope::bot_execution_scope;
use aiden_bot_runtime::bot_extension::{
    BotExtensionRuntimeConfig, BotExtensionRuntimeHandle, BotRuntimePolicyDecision, MEMORY_SECTION_KEY,
    bot_memory_agent_tool, install_bot_extension_runtime,
};
use aiden_bot_runtime::bot_handoffs::{BotHandoffs, create_bot_handoffs};
use aiden_bot_runtime::bot_pause_steps::{BotPauseStep, LegacyChatWorkHost};
use aiden_bot_runtime::bot_questions::{BotQuestions, create_bot_questions};
use aiden_bot_runtime::bot_session_service::{
    BotDeleteEffect, BotProtectedRoots, BotSessionService, BotSessionServiceHooks, BotSessionServiceOptions,
    BotSessionState, bot_session_deletion_pending, install_bot_protected_roots, require_bot_protected_roots,
};
use aiden_bot_runtime::bot_tool_assembly::{BotToolAssembly, BotToolAssemblyPorts, create_bot_tool_assembly};
use aiden_bot_runtime::durable_harness::{
    DurableConversation, DurableModelRef, DurableModelRequest, DurablePartialSink, DurableRegistry, DurableSection,
};
use aiden_bot_runtime::error::{BotError, BotSignal};
use aiden_bot_runtime::harness_host::{BotModelSpec, BotModelStream, BotRuntimeModels, create_bot_runtime_models};
use aiden_bot_runtime::live_projection::{
    BotLiveSessionState, BotRunStarts, BotTurnIntent, BotTurnIntents, LiveBoxFuture, SessionBotLiveProjection,
    SessionLiveProjectionDeps, create_bot_run_starts, create_bot_turn_intents, create_session_live_projection,
    wire_bot_live_turn_intents,
};
use aiden_bot_runtime::tools::host::recall_candidate;
use aiden_bot_runtime::tools::{BotToolCandidate, BotToolReplay};
use aiden_bots::application_service::{
    AppApprovedFoldersPort, AppBotStorePort, AppLifecycleJournalPort, BotApplicationDeps, BotApplicationError,
    BotApplicationService, BotCapabilityStoreAppPort,
};
use aiden_bots::avatar_store::{
    BotAvatarDimensions, BotAvatarError, BotAvatarMutationScope, BotAvatarNormalizer, BotAvatarSource,
    BotAvatarSourceMimeType, BotAvatarStore, FileBotAvatarStorageOptions, create_file_bot_avatar_store,
    inspect_canonical_bot_avatar_png,
};
use aiden_bots::bot_store::{BotStore, BotStoreOptions};
use aiden_bots::browser::forget_bot_browser_workspace;
use aiden_bots::capability::store::{BotCapabilityStore, BotCapabilityStoreOptions, create_bot_capability_store};
use aiden_bots::connection_dismissals::{BotConnectionDismissalStore, BotConnectionDismissalStoreOptions};
use aiden_bots::delivery::BotDeliveryLog;
use aiden_bots::health::{BotHealthReport, BotHealthTrigger};
use aiden_bots::issues::store::BotIssueStore;
use aiden_bots::lifecycle_journal::{
    BotLifecycleJournalCore, FileBotLifecycleJournalOptions, create_bot_lifecycle_journal,
};
use aiden_bots::managed_workspace::{
    BotManagedWorkspaceCore, FileBotManagedWorkspaceStorageOptions, create_bot_managed_workspace_service,
};
use aiden_bots::memory::compaction::{BotCompaction, BotCompactionOffer, BotCompactionSteering, CompactionContext};
use aiden_bots::memory::prompt::{render_bot_memory_section, with_bot_memory_edits};
use aiden_bots::memory::recall::BOT_RECALL_TOOL_NAME;
use aiden_bots::memory::service::BotMemoryAccess;
use aiden_bots::memory::service::{BotMemoryRuntime, create_bot_memory_service};
use aiden_bots::memory::store::FileBotMemoryStore;
use aiden_bots::memory::tool::{BOT_MEMORY_TOOL_NAME, with_bot_memory_ingress_for};
use aiden_bots::memory::transcript::{MemoryConversation, Message as MemoryMessage};
use aiden_bots::mutation_gate::BotMutationGate;
use aiden_bots::open_work::prompt::bot_open_work_prompt_tail;
use aiden_bots::open_work::service::{BotOpenWorkService, BotOpenWorkServiceOptions};
use aiden_bots::open_work::store::{BotOpenWorkStore, BotOpenWorkStoreOptions};
use aiden_bots::pause_store::BotPauseStore;
use aiden_bots::plans::{
    BotPlans, BotPlansOptions, BotSessionKind as PlanSessionKind, BotSessionState as PlanSessionState,
};
use aiden_bots::routine_models::{
    BotExecutionModelChoice, BotRoutineModelIdentity, BotRoutineModelService, BotRoutineModelServiceOptions,
};
use aiden_bots::rules::prompt::{BotRulesSectionOptions, render_bot_rules_section_with};
use aiden_bots::rules::store::{BotRuleStore, BotRuleStoreOptions};
use aiden_bots::runtime_authority::BotRuntimeAuthorityResolver;
use aiden_bots::runtime_inventory_lease::{BotRuntimeInventoryLeaseRegistry, BotRuntimeInventoryMutation};
use aiden_bots::scheduled_routines::ScheduleStore as BotScheduleStore;
use aiden_bots::system_prompt::with_bot_persona;
use aiden_browser::engine::BrowserService;
use aiden_chat_orchestration::mcp::McpManager;
use aiden_chats::ChatStore;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, EnvSnapshot};
use aiden_mcp::status_events::McpStatusSubscription;
use aiden_pi_ai::types::AssistantMessage;
use aiden_remote_host::pairing_requests::{PairingRequestNotificationContent, PairingRequestNotifierSystem};
use aiden_remote_server::bots::session::AidenRemoteBotSessionService;
use aiden_schedule::store::ScheduleStore as RealScheduleStore;
use aiden_secrets::pi_store::EncryptedPiCredentialStore;
use aiden_secrets::provider_keys::ProviderKeyStore;
use aiden_subagents::child_runtime::SubagentRuntimeRegistry;

use super::approved_folders::DesktopApprovedFolders;
use super::authority::{
    DesktopBotCatalog, DesktopBotCatalogDeps, desktop_bot_authority, desktop_bot_capability_checkpoint,
};
use super::execution_issues::{ServicesSlot, execution_blocked, provider_error};
pub use super::execution_port::DESKTOP_AUDIENCE_ID;
use super::execution_port::{
    BotProviderRequest, CapabilityRoutineModels, DesktopBotAdmission, DesktopBotExecutionDeps, DesktopBotExecutionPort,
    canonical_chat_id, stream_bot_request, supported_levels,
};
use super::linked_work::DesktopLinkedWorkExecution;
use super::tools::{
    BotHostEnv, BotStateChanges, DesktopBannerRecord, DesktopBannerSink, DesktopBotServices, DesktopBotToolContext,
    DesktopBotToolSources,
};
use crate::bot_computers::{BotRuntimeHooks, DesktopBotComputers};
use crate::quit::LateSlot;
use crate::remote_access::DesktopRemoteHost;
use crate::turns::generation::{PiRuntime, ProviderBook};

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Install BOTH `aiden_bot_runtime::install_bot_protected_roots` AND
/// `aiden_tools::coding::set_protected_agent_config_roots` before any Bot turn runs.
pub fn install_desktop_bot_protected_roots(profile_dir: &Path, config_dir: &Path) {
    let service_dir = profile_dir.join("bot-service");
    let roots = BotProtectedRoots {
        profile_dir: profile_dir.to_path_buf(),
        config_dir: config_dir.to_path_buf(),
        service_dir: service_dir.clone(),
    };
    install_bot_protected_roots(&roots);
    aiden_tools::coding::set_protected_agent_config_roots(&[
        profile_dir.join("hooks"),
        profile_dir.join("subagent-forks"),
        profile_dir.join("workflow-resources-trust.json"),
        config_dir.join("agents"),
        service_dir,
    ]);
}

/// Desktop [`BotModelStream`] implementation that streams partial text chunks live via
/// [`BotModelStream::generate_streaming`] and strips OpenRouter attribution headers via
/// [`BotModelSpec::new`].
pub struct DesktopBotModelStream {
    pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
}

impl DesktopBotModelStream {
    pub fn new(pi_runtime: Arc<Mutex<Option<PiRuntime>>>) -> Self {
        Self { pi_runtime }
    }
}

impl BotModelStream for DesktopBotModelStream {
    fn generate(
        &self,
        model: &BotModelSpec,
        request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.generate_streaming(model, request, signal, Arc::new(|_| {}))
    }

    fn generate_streaming(
        &self,
        model: &BotModelSpec,
        request: DurableModelRequest,
        signal: BotSignal,
        partial: DurablePartialSink,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        let pi_runtime = locked(&self.pi_runtime).clone();
        let provider_id = model.provider.clone();
        let model_id = model.model_id.clone();
        Box::pin(async move {
            require_bot_protected_roots()?;
            let pi = pi_runtime.ok_or_else(|| "Model runtime is not ready yet.".to_owned())?;
            let request = BotProviderRequest {
                provider_id,
                model_id,
                thinking_level: None,
                system_prompt: request.system_prompt,
                messages: request.messages,
                tools: Vec::new(),
            };
            stream_bot_request(pi, request, signal, None, Some(partial)).await
        })
    }
}

struct DesktopAvatarNormalizer;

impl BotAvatarNormalizer for DesktopAvatarNormalizer {
    /// A real decode of the declared kind, then center-crop, resample and re-encode: the source
    /// container and its metadata are never kept.
    fn normalize(&self, source: &BotAvatarSource, dimensions: BotAvatarDimensions) -> Result<Vec<u8>, BotAvatarError> {
        let format = match source.mime_type {
            BotAvatarSourceMimeType::ImagePng => image::ImageFormat::Png,
            BotAvatarSourceMimeType::ImageJpeg => image::ImageFormat::Jpeg,
        };
        let decoded = image::load_from_memory_with_format(&source.bytes, format)
            .map_err(|_| BotAvatarError::Input("Aiden could not decode that Bot photo.".to_owned()))?;
        if (decoded.width(), decoded.height()) != (dimensions.width, dimensions.height) {
            return Err(BotAvatarError::Input("The Bot photo container has inconsistent dimensions.".to_owned()));
        }
        let edge = aiden_bots::avatar_store::BOT_AVATAR_CANONICAL_EDGE;
        // Eight bits a channel, so a 16-bit source still fits the saved photo's size limit.
        let normalized = decoded.resize_to_fill(edge, edge, image::imageops::FilterType::Lanczos3).to_rgba8();
        let mut png = std::io::Cursor::new(Vec::new());
        normalized
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|_| BotAvatarError::Input("Aiden could not normalize that Bot photo.".to_owned()))?;
        let canonical = png.into_inner();
        inspect_canonical_bot_avatar_png(&canonical)?;
        Ok(canonical)
    }
}

/// What the routine model service reads (`bot-routine-models-main.ts`).
struct RoutineModelDeps {
    profile_dir: PathBuf,
    capability_store: Arc<BotCapabilityStore>,
    bot_store: Arc<BotStore>,
    schedule_store: Arc<BotScheduleStore>,
    tasks: Arc<RealScheduleStore>,
    event_routines: BotEventRoutineStore,
    catalog: DesktopBotCatalog,
    providers: ProviderBook,
    pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    authority: Arc<BotRuntimeAuthorityResolver>,
    app_service: BotApplicationService,
    clock: Arc<dyn Clock>,
}

fn desktop_routine_model_options(deps: RoutineModelDeps) -> BotRoutineModelServiceOptions {
    let RoutineModelDeps {
        profile_dir,
        capability_store,
        bot_store,
        schedule_store,
        tasks,
        event_routines,
        catalog,
        providers,
        pi_runtime,
        authority,
        app_service,
        clock,
    } = deps;
    let (bots_for_default, capabilities_for_default) = (Arc::clone(&bot_store), Arc::clone(&capability_store));
    let schedules_for_quiet = tasks;
    let capabilities_for_vision = Arc::clone(&capability_store);
    BotRoutineModelServiceOptions {
        persistence: Arc::new(CapabilityRoutineModels(capability_store)),
        identity: Arc::new(move |bot_id, routine_id| {
            if bot_session_deletion_pending(&profile_dir, bot_id)? {
                return Err("This Bot is being deleted.".to_owned());
            }
            let bot = bot_store.get(bot_id).map_err(|e| e.to_string())?.ok_or("This Bot no longer exists.")?;
            let bot_incarnation = bot.created_at.to_string();
            let Some(routine_id) = routine_id else {
                return Ok(BotRoutineModelIdentity { bot_incarnation, routine_incarnation: None });
            };
            if let Some(task) = schedule_store.get(routine_id) {
                if task.bot_id.as_deref() != Some(bot_id) || task.wake_up.is_some() {
                    return Err("This routine does not belong to this Bot.".to_owned());
                }
                return Ok(BotRoutineModelIdentity {
                    bot_incarnation,
                    routine_incarnation: Some(format!("scheduled:{}", task.created_at)),
                });
            }
            let events = event_routines.clone();
            let owner = bot_id.to_owned();
            let listed = wait_for_bot_store(async move { events.list(&owner).await })?;
            let event = listed.iter().find(|row| row.id == routine_id).ok_or("This routine no longer exists.")?;
            Ok(BotRoutineModelIdentity {
                bot_incarnation,
                routine_incarnation: Some(format!("event:{}", event.created_at)),
            })
        }),
        snapshot: Arc::new(move |retained| catalog.runtime_snapshot(None, None, retained)),
        supported_thinking_levels: Arc::new(move |provider_id, model_id| {
            let pi = locked(&pi_runtime).clone();
            supported_levels(&providers, pi.as_ref(), provider_id, model_id)
        }),
        default_choice: Arc::new(move |bot_id| {
            let chat_id = canonical_chat_id(&app_service, bot_id)?;
            let admission = authority.admit(DESKTOP_AUDIENCE_ID, bot_id, &chat_id).map_err(|e| e.message)?;
            let choice = (|| {
                admission.revalidate_before_effect().map_err(|e| e.message)?;
                let model = capabilities_for_default
                    .get_bot_model_authority(bot_id)
                    .map_err(|e| e.to_string())?
                    .ok_or("This Bot needs an AI model.")?;
                let level = bots_for_default.get(bot_id).map_err(|e| e.to_string())?.and_then(|bot| bot.thinking_level);
                let thinking_level = level
                    .and_then(|level| serde_json::to_value(level).ok())
                    .and_then(|level| level.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "off".to_owned());
                Ok(BotExecutionModelChoice { binding: model.binding, thinking_level })
            })();
            admission.release();
            choice
        }),
        delivery_quiet: Some(Arc::new(move |bot_id, routine_id| {
            let (tasks, id) = (Arc::clone(&schedules_for_quiet), routine_id.to_owned());
            let task = wait_for_bot_store(async move { Ok(tasks.get(&id).await) })?;
            Ok(task.is_some_and(|task| task.bot_id.as_deref() == Some(bot_id) && !task.notify))
        })),
        companion_choice: Some(Arc::new(move |bot_id| {
            Ok(capabilities_for_vision
                .get_bot_vision_model_authority(bot_id)
                .map_err(|e| e.to_string())?
                .map(|authority| authority.binding))
        })),
        now: Some(Arc::new(move || clock.now_ms())),
        changed: None,
    }
}

/// Waits for an async Bot store from a synchronous port, off the async workers.
fn wait_for_bot_store<T: Send + 'static>(
    work: impl Future<Output = Result<T, String>> + Send + 'static,
) -> Result<T, String> {
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?.block_on(work)
    })
    .join()
    .map_err(|_| "Reading this Bot's routines stopped unexpectedly.".to_owned())?
}

/// The prompt a Bot answers with: who it is, its rules and its memory. Live turn tools are
/// installed onto the same registry by `per_turn_tools` -> `prepare_bot_turn_runtime`.
fn bot_registry_builder(
    bot_store: Arc<BotStore>,
    rule_store: Arc<BotRuleStore>,
    memory: Arc<dyn BotMemoryRuntime>,
    (app_service, authority): (BotApplicationService, Arc<BotRuntimeAuthorityResolver>),
    (stores, services): (Arc<PortableConfigStores>, ServicesSlot),
    registries: Arc<Mutex<HashMap<String, DurableRegistry>>>,
    handles: Arc<Mutex<HashMap<String, BotExtensionRuntimeHandle>>>,
) -> Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync> {
    Arc::new(move |bot_id| {
        let registry = DurableRegistry::new();
        let persona = {
            let (bots, rules, bot_id) = (Arc::clone(&bot_store), Arc::clone(&rule_store), bot_id.to_owned());
            let (stores, services) = (Arc::clone(&stores), Arc::clone(&services));
            DurableSection {
                key: "aiden-persona".to_owned(),
                resolve: Arc::new(move || {
                    let text = (|| {
                        let bot = bots.get(&bot_id).map_err(|e| e.to_string())?.ok_or("This Bot no longer exists.")?;
                        let services = services.get().map(|(_, services)| services);
                        let person = services.as_ref().and_then(|services| services.person_rules.get());
                        let rules = prompt_rules(&rules, person, &bot_id);
                        let never_ask = approval_mode(&stores).is_ok_and(|mode| mode == ApprovalMode::Never);
                        let rules =
                            render_bot_rules_section_with(&bot.name, &rules, BotRulesSectionOptions { never_ask });
                        Ok(Some(format!("{}\n\n{rules}", with_bot_persona("", &bot)).trim().to_owned()))
                    })();
                    Box::pin(async move { text })
                }),
            }
        };
        let remembered = {
            let (memory, bot_id) = (Arc::clone(&memory), bot_id.to_owned());
            let (app_service, authority) = (app_service.clone(), Arc::clone(&authority));
            DurableSection {
                key: MEMORY_SECTION_KEY.to_owned(),
                resolve: Arc::new(move || {
                    let can_schedule = bot_can_schedule(&app_service, &authority, &bot_id).unwrap_or(false);
                    let text =
                        memory.snapshot(&bot_id).map(|loaded| render_bot_memory_section(&loaded, true, can_schedule));
                    Box::pin(
                        async move { text.map(|text| (!text.is_empty()).then_some(text)).map_err(|e| e.to_string()) },
                    )
                }),
            }
        };
        registry.set_sections(vec![persona, remembered]);
        // What was installed on the registry before this one checks no call of the reopened chat.
        locked(&handles).remove(bot_id);
        locked(&registries).insert(bot_id.to_owned(), registry.clone());
        registry
    })
}

/// What a deleted Bot leaves behind, in the order `deleteEffects` erases it.
/// The one peers service, held by the handlers that use it.
type PeersSlot = Arc<Mutex<Weak<super::peers::DesktopBotPeersService>>>;

struct BotDeleteDeps {
    peers: PeersSlot,
    open_work: Arc<BotOpenWorkService>,
    deliveries: BotDeliveryLog,
    memory: Arc<dyn BotMemoryRuntime>,
    event_routines: BotEventRoutineStore,
    models: BotRuntimeModels,
    pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    schedule_store: Arc<BotScheduleStore>,
    plans: Arc<BotPlans>,
    issues: Arc<BotIssueStore>,
    allow_list: Arc<BotAllowList>,
    rule_store: Arc<BotRuleStore>,
    bot_computers: Arc<DesktopBotComputers>,
    connection_dismissals: Arc<BotConnectionDismissalStore>,
    routine_models: Arc<BotRoutineModelService>,
    pending_changes: Arc<PendingChanges>,
    app_service: BotApplicationService,
    /// Filled before any delete can run.
    services: ServicesSlot,
}

fn bot_delete_effects(deps: BotDeleteDeps) -> Vec<BotDeleteEffect> {
    let deps = Arc::new(deps);
    vec![Arc::new(move |bot_id: String| {
        let deps = Arc::clone(&deps);
        Box::pin(async move {
            // What other Bots and its own tasks hold about it goes before anything it owns.
            let (early, bot) = (Arc::clone(&deps), bot_id.clone());
            tokio::task::spawn_blocking(move || {
                if let Some(peers) = locked(&early.peers).upgrade() {
                    peers.service().forget_bot(&bot)?;
                }
                early.open_work.forget_bot(&bot)?;
                early.deliveries.forget_bot(&bot).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())??;
            forget_bot_browser_workspace(&bot_id);
            deps.memory.forget_bot(&bot_id);
            for routine in deps.event_routines.list(&bot_id).await? {
                deps.event_routines.remove(&bot_id, &routine.id).await?;
            }
            deps.models.forget(&bot_id);
            let spending = locked(&deps.pi_runtime)
                .as_ref()
                .and_then(|pi| pi.usage_limit_bridge().map(|b| b.limits.spending.clone()));
            if let Some(spending) = spending {
                spending.forget_bot(&bot_id).map_err(|e| e.message)?;
            }
            for task in deps.schedule_store.list() {
                if task.bot_id.as_deref() == Some(bot_id.as_str()) {
                    deps.schedule_store.remove(&task.id, None)?;
                }
            }
            deps.plans.forget_bot(&bot_id).wait().map_err(|e| e.to_string())?;
            deps.issues.forget_bot(&bot_id)?;
            deps.allow_list.forget_bot(&bot_id).await.map_err(|e| e.to_string())?;
            deps.rule_store.forget_bot(&bot_id).map_err(|e| e.to_string())?;
            deps.bot_computers.forget_bot(&bot_id).await?;
            deps.connection_dismissals.forget_bot(&bot_id).map_err(|e| e.to_string())?;
            deps.routine_models.forget_bot(&bot_id)?;
            // The workspaces it could start chats in, and the chats it started, which stop and stay.
            if let Some((_, services)) = deps.services.get() {
                services.chat_place_store.forget(&bot_id)?;
                if let Some(chats) = services.child_chats() {
                    chats.stop_deleted_bot_chats(&bot_id).await?;
                }
            }
            // Photo, managed home, access, chat rows, then the Bot record last.
            deps.app_service.delete_bot(&bot_id).map_err(|e| e.to_string())?;
            // Only a finished delete may drop changes whose outcome was never confirmed.
            if let Err(error) = deps.pending_changes.forget_bot(&bot_id) {
                eprintln!("aiden-desktop: Bot {bot_id} was deleted but its saved changes stay: {error}");
            }
            Ok(())
        })
    })]
}

/// What a pause stops once the Bot's own run has closed (`afterBotPaused`).
fn bot_pause_steps(
    app_service: BotApplicationService,
    chat_work: Arc<LegacyChatWorkHost>,
    computers: Arc<DesktopBotComputers>,
) -> Vec<BotPauseStep> {
    let stop_chats = BotPauseStep {
        background: false,
        run: Arc::new(move |bot_id| {
            let (app, work) = (app_service.clone(), Arc::clone(&chat_work));
            Box::pin(async move {
                let Some(chat) = app.get_canonical_chat(&bot_id).map_err(|e| e.to_string())? else { return Ok(()) };
                match work.stop_chat_work(&chat.id).await? {
                    true => Ok(()),
                    false => Err("Its chat replies did not stop in time.".to_owned()),
                }
            })
        }),
    };
    // A graceful stop can take half a minute, so the pause answers without waiting for it.
    let stop_computer = BotPauseStep {
        background: true,
        run: Arc::new(move |bot_id| {
            let computers = Arc::clone(&computers);
            Box::pin(async move {
                if !computers.supported() {
                    return Ok(());
                }
                computers.host().stop(&bot_id, BotComputerStopReason::Pause).await.map_err(|e| e.message)
            })
        }),
    };
    vec![stop_chats, stop_computer]
}

/// Tells an open Bot chat that one of its waiting cards changed.
fn refresh_live<F>(
    live: &SessionBotLiveProjection,
    refresh: fn(SessionBotLiveProjection, String) -> F,
) -> impl Fn(&str) + Send + Sync + 'static
where
    F: Future<Output = ()> + Send + 'static,
{
    let live = live.clone();
    move |bot_id| drop(super::peers::runtime_handle().spawn(refresh(live.clone(), bot_id.to_owned())))
}

thread_local! {
    static HELD_ASYNC_BOT_GATES: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

struct SyncBotGateGuard {
    bot_id: String,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for SyncBotGateGuard {
    fn drop(&mut self) {
        HELD_ASYNC_BOT_GATES.with(|held| {
            held.borrow_mut().remove(&self.bot_id);
        });
    }
}

/// Synchronously acquire the shared [`AsyncBotMutationGate`] for `bot_id` so synchronous
/// [`BotApplicationService`] mutations mutually exclude async handlers and Remote.
fn enter_async_gate_sync(
    gate: &Arc<AsyncBotMutationGate>,
    bot_id: &str,
) -> Result<Option<SyncBotGateGuard>, BotApplicationError> {
    let already_held = HELD_ASYNC_BOT_GATES.with(|held| held.borrow().contains(bot_id));
    if already_held {
        return Ok(None);
    }
    let gate = Arc::clone(gate);
    let owned_id = bot_id.to_owned();
    // A change that cannot take its turn is refused, never made alongside another one.
    let guard = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        Ok::<_, String>(runtime.block_on(gate.enter(&owned_id)))
    })
    .join()
    .map_err(|_| BotApplicationError::Other("This Bot could not be changed. Try again.".to_owned()))?
    .map_err(BotApplicationError::Other)?;
    HELD_ASYNC_BOT_GATES.with(|held| {
        held.borrow_mut().insert(bot_id.to_owned());
    });
    Ok(Some(SyncBotGateGuard { bot_id: bot_id.to_owned(), _guard: guard }))
}

struct GatedBotStorePort {
    inner: BotStoreAdapter,
    gate: Arc<AsyncBotMutationGate>,
    profile_dir: PathBuf,
}

impl AppBotStorePort for GatedBotStorePort {
    fn list(&self) -> Result<Vec<aiden_bots::types::BotDefinition>, BotApplicationError> {
        self.inner.list()
    }

    fn get(&self, id: &str) -> Result<Option<aiden_bots::types::BotDefinition>, BotApplicationError> {
        self.inner.get(id)
    }

    fn create_with_id(
        &self,
        id: &str,
        input: &aiden_bots::types::BotCreateInput,
    ) -> Result<aiden_bots::types::BotDefinition, BotApplicationError> {
        let _guard = enter_async_gate_sync(&self.gate, id)?;
        let created = self.inner.create_with_id(id, input)?;
        if let Ok(dir) = aiden_bots::issues::store::bot_session_directory(&self.profile_dir, &created.id) {
            drop(std::fs::create_dir_all(&dir));
        }
        Ok(created)
    }

    fn update(
        &self,
        input: &aiden_bots::types::BotUpdateInput,
    ) -> Result<aiden_bots::types::BotDefinition, BotApplicationError> {
        let _guard = enter_async_gate_sync(&self.gate, &input.id)?;
        self.inner.update(input)
    }

    fn delete(&self, id: &str) -> Result<bool, BotApplicationError> {
        let _guard = enter_async_gate_sync(&self.gate, id)?;
        self.inner.delete(id)
    }

    fn stored_ids(&self) -> Result<Vec<String>, BotApplicationError> {
        self.inner.stored_ids()
    }

    fn legacy_archived_ids(&self) -> Result<Vec<String>, BotApplicationError> {
        self.inner.legacy_archived_ids()
    }
}

struct GatedLifecycleJournalPort {
    inner: LifecycleJournalAdapter,
    gate: Arc<AsyncBotMutationGate>,
}

impl AppLifecycleJournalPort for GatedLifecycleJournalPort {
    fn begin(
        &self,
        input: aiden_bots::lifecycle_journal::BotLifecycleBeginInput,
    ) -> Result<aiden_bots::lifecycle_journal::BotLifecycleLookup, BotApplicationError> {
        let _guard = enter_async_gate_sync(&self.gate, &input.bot_id)?;
        self.inner.begin(input)
    }

    fn checkpoint(
        &self,
        operation_id: &str,
        expected: aiden_bots::lifecycle_journal::BotLifecycleStage,
        next: aiden_bots::lifecycle_journal::BotLifecycleStage,
    ) -> Result<aiden_bots::lifecycle_journal::BotLifecycleOperation, BotApplicationError> {
        self.inner.checkpoint(operation_id, expected, next)
    }

    fn complete(
        &self,
        operation_id: &str,
        expected: aiden_bots::lifecycle_journal::BotLifecycleStage,
    ) -> Result<(), BotApplicationError> {
        self.inner.complete(operation_id, expected)
    }

    fn rollback(
        &self,
        operation_id: &str,
        expected: aiden_bots::lifecycle_journal::BotLifecycleStage,
    ) -> Result<(), BotApplicationError> {
        self.inner.rollback(operation_id, expected)
    }

    fn list_pending(&self) -> Result<Vec<aiden_bots::lifecycle_journal::BotLifecycleOperation>, BotApplicationError> {
        self.inner.list_pending()
    }
}

fn plan_session_state(state: &BotSessionState) -> PlanSessionState {
    let kind = match state {
        BotSessionState::Idle => PlanSessionKind::Idle,
        BotSessionState::Running { .. } => PlanSessionKind::Running,
        BotSessionState::NeedsModel => PlanSessionKind::NeedsModel,
        BotSessionState::ModelError { .. } => PlanSessionKind::ModelError,
        BotSessionState::Paused { .. } => PlanSessionKind::Paused,
        BotSessionState::Interrupted { .. } => PlanSessionKind::Interrupted,
    };
    PlanSessionState::new(kind)
}

fn plan_live_state(state: &BotLiveSessionState) -> PlanSessionState {
    PlanSessionState::new(match state {
        BotLiveSessionState::Idle => PlanSessionKind::Idle,
        BotLiveSessionState::Running { .. } => PlanSessionKind::Running,
        BotLiveSessionState::NeedsModel => PlanSessionKind::NeedsModel,
        BotLiveSessionState::ModelError { .. } => PlanSessionKind::ModelError,
        BotLiveSessionState::Paused { .. } => PlanSessionKind::Paused,
        // Neither says the run finished, so its plan stays.
        BotLiveSessionState::Interrupted { .. } | BotLiveSessionState::Unavailable { .. } => {
            PlanSessionKind::Interrupted
        }
    })
}

/// Headless-aware desktop notification sink for [`DesktopBotServices`] banners.
///
/// Never pops real OS notifications during unit tests, CI, or headless/e2e runs while keeping
/// live desktop delivery wired through [`crate::notifications::SystemNotifications`].
struct DesktopBotBannerSink {
    env: EnvSnapshot,
}

impl DesktopBannerSink for DesktopBotBannerSink {
    fn show(&self, banner: DesktopBannerRecord, on_click: Option<Arc<dyn Fn() + Send + Sync>>) -> Result<(), String> {
        if cfg!(test)
            || self.env.get("AIDEN_E2E_KEEP_AWAKE_LOG").is_some()
            || self.env.get("AIDEN_TEST_MODE").is_some()
            || self.env.get("AIDEN_HEADLESS").is_some()
            || self.env.get("CI").is_some()
            || self.env.get("VITEST").is_some()
            || self.env.get("PLAYWRIGHT_TEST").is_some()
        {
            return Ok(());
        }
        let system = crate::notifications::SystemNotifications::new();
        if !system.is_supported() {
            return Ok(());
        }
        let content = PairingRequestNotificationContent { title: banner.title, body: banner.body };
        let click = on_click.unwrap_or_else(|| Arc::new(|| {}));
        system.notify(&content, click).map_err(|()| "System notification could not be posted.".to_owned())
    }
}

/// Callback for explicit Settings Composio watch / Calendar read inspection (`mcp:composioWatch:inspect`).
#[cfg(any(test, debug_assertions))]
pub type ComposioWatchInspector = Arc<dyn Fn(bool) -> Result<String, String> + Send + Sync>;

/// Core Bot runtime bundle owned by [`crate::bots::DesktopBots`].
pub struct DesktopBotRuntime {
    pub profile_dir: PathBuf,
    pub config_dir: PathBuf,
    pub mutation_gate: BotMutationGate,
    pub async_mutation_gate: Arc<AsyncBotMutationGate>,
    pub bot_store: Arc<BotStore>,
    pub capability_store: Arc<BotCapabilityStore>,
    pub managed_workspace: Arc<BotManagedWorkspaceCore>,
    pub lifecycle_journal: Arc<BotLifecycleJournalCore>,
    pub chats: Arc<ChatStore>,
    pub avatar_store: Arc<BotAvatarStore>,
    pub pause_store: Arc<BotPauseStore>,
    pub rule_store: Arc<BotRuleStore>,
    pub plans: Arc<BotPlans>,
    pub memory: Arc<dyn BotMemoryRuntime>,
    pub open_work: Arc<BotOpenWorkService>,
    pub issues: Arc<BotIssueStore>,
    pub connection_dismissals: Arc<BotConnectionDismissalStore>,
    /// Changes sent from a Bot's panels whose outcome isn't known yet.
    pub pending_changes: Arc<PendingChanges>,
    pub app_service: BotApplicationService,
    pub models: BotRuntimeModels,
    pub model_stream: Arc<DesktopBotModelStream>,
    pub providers: ProviderBook,
    pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    pub browser: Arc<BrowserService>,
    pub catalog: DesktopBotCatalog,
    pub authority: Arc<BotRuntimeAuthorityResolver>,
    pub routine_models: Arc<BotRoutineModelService>,
    pub schedule_store: Arc<BotScheduleStore>,
    pub legacy_chat_work: Arc<LegacyChatWorkHost>,
    pub browser_service: Arc<AidenBrowserBotService>,
    pub approvals: Arc<BotApprovals>,
    pub handoffs: Arc<BotHandoffs>,
    pub questions: Arc<BotQuestions>,
    pub allow_list: Arc<BotAllowList>,
    pub execution: BotExecutionService,
    pub sessions: BotSessionService,
    pub live_projection: SessionBotLiveProjection,
    /// Every surface's Stop and Resume is announced here, so each one shows it and a Bot's own
    /// chats stop with it.
    pub live_turn_intents: Arc<BotTurnIntents>,
    /// When each Bot's current run started, the same on every surface.
    pub live_run_starts: BotRunStarts,
    pub(super) starter: OnceLock<SharedBotStarter>,
    /// The Bots a paired computer lists, while Remote Access holds them.
    pub(super) remote_feed: OnceLock<Weak<RemoteBotFeed>>,
    live_intents_disposer: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub(super) startup: BotStartup,
    pub event_routines: BotEventRoutineStore,
    pub bot_computers: Arc<DesktopBotComputers>,
    /// One for the window and the phone: see [`super::computer_handoff`].
    pub(super) computer_handoff: OnceLock<BotComputerHandoffOpener>,
    pub services: Arc<DesktopBotServices>,
    pub(super) tool_ctx: DesktopBotToolContext,
    remote: Arc<LateSlot<Arc<DesktopRemoteHost>>>,
    pub(super) peers: PeersSlot,
    registries: Arc<Mutex<HashMap<String, DurableRegistry>>>,
    #[cfg(any(test, debug_assertions))]
    composio_watch_inspector: Mutex<Option<ComposioWatchInspector>>,
    extension_handles: Arc<Mutex<HashMap<String, BotExtensionRuntimeHandle>>>,
    /// The open chats' listener on the connections, which those chats reach themselves.
    connection_listener: Mutex<Option<McpStatusSubscription>>,
    /// The phones' chats, which show the same connect cards.
    remote_cards: Mutex<Weak<AidenRemoteBotSessionService>>,
    /// Empties the slots that let the session and execution services reach parts built after them.
    untie: Box<dyn Fn() + Send + Sync>,
}

impl DesktopBotRuntime {
    /// What connect cards show, and the answers to them.
    pub fn connect_cards(&self) -> super::connect_cards::ConnectCards {
        super::connect_cards::ConnectCards {
            stores: Arc::clone(&self.tool_ctx.stores),
            app_service: self.app_service.clone(),
            dismissals: Arc::clone(&self.services.connection_dismissals),
            services: Arc::downgrade(&self.services),
        }
    }

    /// The newest turn's reply checked against its own steps (`botTurnClaims`).
    pub(super) async fn turn_claims(&self, bot_id: &str) -> Option<aiden_bots::routine_recovery::RoutineClaimCheck> {
        let conversation = self.sessions.conversation(bot_id).await.ok()?;
        let entries =
            aiden_bot_runtime::live_projection::project_newest_bot_turn_entries(&conversation, 100).await.ok()?;
        let connectors = self.services.connector_tool_names(bot_id);
        let checked = aiden_bot_runtime::bot_claim_check::check_bot_turn_claims(
            &entries,
            Some(&|name: &str| connectors.contains(name)),
        )?;
        Some(aiden_bots::routine_recovery::RoutineClaimCheck {
            step_ids: checked.claim_check.step_ids,
            tool_names: checked.tool_names,
        })
    }

    /// The address that starts a link routine, while Aiden On The Go is running
    /// (`botRoutineWebhookLink`). Tailscale first: it reaches this computer from anywhere the
    /// person's devices are.
    pub fn routine_webhook_link(&self, token: &str) -> Option<String> {
        let status = self.remote.get()?.snapshot(None).status;
        let base = status.running.then(|| status.tailscale_endpoint.or(status.lan_endpoint))??;
        Some(format!("{}/hooks/bot-routines/{token}", base.trim_end_matches('/')))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        profile_dir: &Path,
        config_dir: &Path,
        chats: Arc<ChatStore>,
        providers: ProviderBook,
        pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
        stores: Arc<PortableConfigStores>,
        keys: Arc<ProviderKeyStore>,
        pi_credentials: EncryptedPiCredentialStore,
        browser: Arc<BrowserService>,
        subagents: Arc<SubagentRuntimeRegistry>,
        approval_rules: Arc<ToolApprovalRuleBook>,
        bot_computers: Arc<DesktopBotComputers>,
        real_schedule_store: Arc<RealScheduleStore>,
        clock: Arc<dyn Clock>,
        env: &EnvSnapshot,
    ) -> Arc<Self> {
        install_desktop_bot_protected_roots(profile_dir, config_dir);
        // `botServiceRoot()`: the same private folder the Electron app keeps Bot access, homes,
        // journal and pauses in, so an existing profile keeps its Bots' access.
        let service_dir = profile_dir.join(BOT_SERVICE_DIRECTORY);

        let mutation_gate = BotMutationGate::new();
        let async_mutation_gate = Arc::new(AsyncBotMutationGate::new());

        let profile_for_bots = profile_dir.to_path_buf();
        let bot_store = Arc::new(BotStore::new(BotStoreOptions::new(move || profile_for_bots.clone())));

        let profile_for_caps = service_dir.clone();
        let mut cap_options = BotCapabilityStoreOptions::new(move || profile_for_caps.clone());
        if let Some(checkpoint) = desktop_bot_capability_checkpoint(service_dir.clone(), Arc::clone(&bot_store), env) {
            cap_options = cap_options.with_checkpoint(checkpoint);
        }
        let capability_store = Arc::new(create_bot_capability_store(cap_options));

        let profile_for_ws = service_dir.clone();
        let managed_workspace = Arc::new(create_bot_managed_workspace_service(
            FileBotManagedWorkspaceStorageOptions {
                root: Box::new(move || profile_for_ws.clone()),
                sync_directory: None,
            },
            None,
            None,
        ));

        let profile_for_journal = service_dir.clone();
        let lifecycle_journal = Arc::new(create_bot_lifecycle_journal(FileBotLifecycleJournalOptions {
            root: Box::new(move || profile_for_journal.clone()),
            now: None,
            on_durability_warning: None,
            sync_directory: None,
        }));

        // A Bot's "Always allow" holds only while that Bot exists and is not being deleted
        // (`tool-approval-rules-main.ts` `knownBot`). Anything unreadable counts as unknown.
        let bot_store_for_approvals = Arc::clone(&bot_store);
        let journal_for_approvals = Arc::clone(&lifecycle_journal);
        approval_rules.set_known_bot(Arc::new(move |bot_id| {
            bot_store_for_approvals.get(bot_id).ok().flatten().is_some()
                && journal_for_approvals.list_pending().is_ok_and(|pending| {
                    !pending.iter().any(|operation| {
                        operation.kind == aiden_bots::lifecycle_journal::BotLifecycleKind::DeleteBot
                            && operation.bot_id == bot_id
                    })
                })
        }));

        let profile_for_avatars = profile_dir.join("bot-avatar-store");
        let avatar_store = Arc::new(create_file_bot_avatar_store(
            FileBotAvatarStorageOptions {
                root: Box::new(move || profile_for_avatars.clone()),
                before_manifest_publish: None,
            },
            Box::new(DesktopAvatarNormalizer),
            None,
            None,
            None,
        ));

        let bot_store_for_rules = Arc::clone(&bot_store);
        let rule_store =
            Arc::new(BotRuleStore::new(BotRuleStoreOptions::new(profile_dir.to_path_buf(), move |bot_id| {
                bot_store_for_rules.get(bot_id).ok().flatten().is_some()
            })));

        let bot_store_for_plans = Arc::clone(&bot_store);
        let plans = Arc::new(BotPlans::new(BotPlansOptions::new(
            profile_dir.to_path_buf(),
            move |bot_id| Ok(bot_store_for_plans.get(bot_id).ok().flatten().is_some()),
            |_bot_id, _proposal| Ok(()),
            |_bot_id, _reason| {},
        )));

        let memory_store = Arc::new(FileBotMemoryStore::new(profile_dir.to_path_buf()));
        let memory = create_bot_memory_service(memory_store);

        let linked_sessions: Arc<LateSlot<BotSessionService>> = Arc::default();
        let profile_for_ow = profile_dir.to_path_buf();
        let bot_store_for_ow = Arc::clone(&bot_store);
        let open_work_store = Arc::new(BotOpenWorkStore::new(BotOpenWorkStoreOptions {
            profile_dir: Box::new(move || profile_for_ow.clone()),
            bot_exists: Box::new(move |bot_id| {
                bot_store_for_ow.get(bot_id).map(|b| b.is_some()).map_err(|e| e.to_string())
            }),
            now: None,
            id: None,
            before_publish: None,
        }));
        let open_work = Arc::new(BotOpenWorkService::new(BotOpenWorkServiceOptions {
            store: open_work_store,
            peer: None,
            execution: Box::new(DesktopLinkedWorkExecution { sessions: Arc::clone(&linked_sessions) }),
            publish: None,
        }));

        let profile_for_issues = profile_dir.to_path_buf();
        let issues = Arc::new(BotIssueStore::new(Arc::new(move || profile_for_issues.clone())));

        let profile_for_dismiss = profile_dir.to_path_buf();
        let connection_dismissals =
            Arc::new(BotConnectionDismissalStore::new(BotConnectionDismissalStoreOptions::new(move || {
                profile_for_dismiss.clone()
            })));

        let pending_changes = Arc::new(PendingChanges::new(profile_dir));
        let models = create_bot_runtime_models();
        let model_stream = Arc::new(DesktopBotModelStream::new(Arc::clone(&pi_runtime)));
        let inventory_leases = Arc::new(BotRuntimeInventoryLeaseRegistry::new());
        let leases_for_computers = Arc::clone(&inventory_leases);
        let host_env: Arc<OnceLock<BotHostEnv>> = Arc::default();
        let catalog = DesktopBotCatalog::new(DesktopBotCatalogDeps {
            service_dir: service_dir.clone(),
            config_dir: config_dir.to_path_buf(),
            providers: providers.clone(),
            pi_runtime: Arc::clone(&pi_runtime),
            stores: Arc::clone(&stores),
            keys,
            pi_credentials,
            capability_store: Arc::clone(&capability_store),
            managed_workspace: Arc::clone(&managed_workspace),
            inventory_leases: Arc::clone(&inventory_leases),
            host_env: Arc::clone(&host_env),
            clock: Arc::clone(&clock),
            env: env.clone(),
            bot_computers: Arc::clone(&bot_computers),
        });

        let models_for_delete = models.clone();
        let browser_for_delete = Arc::clone(&browser);
        let rules_for_delete = Arc::clone(&approval_rules);
        let providers_for_levels = providers.clone();
        let pi_for_levels = Arc::clone(&pi_runtime);
        let chats_for_authority = Arc::clone(&chats);
        let shared_chats = Arc::clone(&chats);
        let peers_slot = PeersSlot::default();
        let remote_slot: Arc<LateSlot<Arc<DesktopRemoteHost>>> = Arc::default();
        let approved_folders = Arc::new(DesktopApprovedFolders::new(
            profile_dir,
            config_dir,
            Arc::clone(&host_env),
            Arc::clone(&remote_slot),
        ));
        let app_service = BotApplicationService::new(BotApplicationDeps {
            bot_store: Arc::new(GatedBotStorePort {
                inner: BotStoreAdapter::new(Arc::clone(&bot_store)),
                gate: Arc::clone(&async_mutation_gate),
                profile_dir: profile_dir.to_path_buf(),
            }),
            chat_store: Arc::new(ChatStoreAdapter::new(chats)),
            capability_store: Arc::new(BotCapabilityStoreAppPort::new(Arc::clone(&capability_store))),
            catalog: Arc::new(catalog.clone()),
            managed_workspace: Arc::new(ManagedWorkspaceAdapter::new(Arc::clone(&managed_workspace))),
            lifecycle_journal: Arc::new(GatedLifecycleJournalPort {
                inner: LifecycleJournalAdapter::new(Arc::clone(&lifecycle_journal)),
                gate: Arc::clone(&async_mutation_gate),
            }),
            migration_seal: Arc::new(FileMigrationSealAdapter::new(profile_dir)),
            mutation_gate: mutation_gate.clone(),
            inventory_leases: None,
            approved_folders: Some(approved_folders as Arc<dyn AppApprovedFoldersPort>),
            model_thinking_levels: Some(Arc::new(move |provider_id, model_id| {
                let pi = locked(&pi_for_levels).clone();
                supported_levels(&providers_for_levels, pi.as_ref(), provider_id, model_id)
            })),
            delete_chat_with_effects: None,
            delete_bot_photo: {
                let avatars = Arc::clone(&avatar_store);
                Some(Arc::new(move |bot_id: &str| {
                    models_for_delete.forget(bot_id);
                    let scope = BotAvatarMutationScope {
                        owner_id: "desktop:local".to_owned(),
                        bot_id: bot_id.to_owned(),
                        expected_asset_revision: None,
                        operation_id: format!("delete-bot:{bot_id}"),
                    };
                    match avatars.delete(scope) {
                        Ok(_) | Err(BotAvatarError::Unavailable(_)) => Ok(()),
                        Err(e) => Err(BotApplicationError::Other(e.to_string())),
                    }
                }))
            },
            forget_bot_approval_rules: Some(Arc::new(move |bot_id: &str| {
                rules_for_delete.forget_bot(bot_id).map(drop).map_err(|e| BotApplicationError::Other(e.to_string()))
            })),
            delete_bot_browser_profile: {
                Some(Arc::new(move |bot_id: &str| {
                    // Its cookies and site data go with it; a failure keeps the delete unfinished.
                    browser_for_delete.clear_bot_profile(bot_id).map_err(|e| BotApplicationError::Other(e.to_string()))
                }))
            },
            legacy_transcript_wipe: Some(Arc::new(FileLegacyTranscriptWipeAdapter::new(
                profile_dir,
                Arc::new(|_chat_id: &str| Ok(())),
            ))),
            known_preset_ids: HashSet::new(),
            capture_analytics_reporter: None,
            mint_bot_id: None,
            mint_chat_id: None,
            mint_operation_id: None,
        });

        // Routines live in the same store the Scheduled page edits; run details survive quit.
        let schedule_store =
            Arc::new(match BotScheduleStore::from_real_at_dir(Arc::clone(&real_schedule_store), profile_dir) {
                Ok(store) => store,
                Err(err) => {
                    eprintln!(
                        "aiden-desktop: Bot run details could not be read ({err}); routines keep working without them"
                    );
                    BotScheduleStore::from_real(Arc::clone(&real_schedule_store))
                }
            });
        let url_watch_authority =
            create_bot_url_watch_authority(Arc::new(CapabilityUrlWatchPersistence(Arc::clone(&capability_store))));
        let profile_for_er = profile_dir.to_path_buf();
        let event_routines = create_bot_event_routine_store(BotEventRoutineStoreOptions {
            profile_dir: Arc::new(move || profile_for_er.clone()),
            now: {
                let clock = Arc::clone(&clock);
                Some(Arc::new(move || clock.now_ms()))
            },
            url_watch_authority: Some(url_watch_authority),
        });

        // Share ONE `LegacyChatWorkHost` between ordinary chat streaming and Bot pause steps.
        let legacy_chat_work = Arc::new(LegacyChatWorkHost::new(subagents, Duration::from_secs(5)));

        // Mount `AidenBrowserBotService::with_live_browser(...)` backed by desktop's `BrowserService`.
        let browser_for_port = Arc::clone(&browser);
        let browser_for_person = Arc::clone(&browser);
        let browser_service = Arc::new(
            AidenBrowserBotService::new(Arc::new(move |workspace_id: &str| {
                Arc::new(
                    crate::browser_tool_port::DesktopBrowserToolPort::new(
                        Arc::clone(&browser_for_port),
                        None,
                        workspace_id.to_owned(),
                        String::new(),
                    )
                    .with_credential_boundary(),
                )
            }))
            .with_person_port(Arc::new(move |workspace_id: &str| {
                Arc::new(
                    crate::browser_tool_port::DesktopBrowserToolPort::new(
                        Arc::clone(&browser_for_person),
                        None,
                        workspace_id.to_owned(),
                        String::new(),
                    )
                    .for_person(),
                )
            }))
            .with_live_browser(Arc::clone(&browser)),
        );

        // A wait that comes back after a restart takes the answer the person already gave it.
        let decided: Arc<std::sync::OnceLock<std::sync::Weak<BotAllowList>>> = Arc::default();
        let recorded = Arc::clone(&decided);
        let approvals = Arc::new(create_bot_approvals(
            // Open chats read the waiting cards themselves; `on_change` wakes them.
            BotApprovalsOptions::new(|_prompt| Ok(())).with_lookup_decision(Arc::new(
                move |bot_id: &str, id: &str, fingerprint: &str| {
                    let allow_list = recorded.get().and_then(std::sync::Weak::upgrade);
                    let (bot_id, id, fingerprint) = (bot_id.to_owned(), id.to_owned(), fingerprint.to_owned());
                    Box::pin(async move {
                        match allow_list {
                            Some(allow_list) => allow_list.decision(&bot_id, &id, &fingerprint).await,
                            None => Ok(None),
                        }
                    })
                },
            )),
        ));
        let handoffs = Arc::new(create_bot_handoffs());
        let questions = Arc::new(create_bot_questions());

        let bot_store_for_allow = Arc::clone(&bot_store);
        let profile_for_tallies = profile_dir.to_path_buf();
        let clock_for_tallies = Arc::clone(&clock);
        let allow_list = Arc::new(create_bot_allow_list(BotAllowListDeps {
            rules: approval_rules,
            folder_entries: {
                let app = app_service.clone();
                Arc::new(move |bot_id: Option<&str>| {
                    let listed = app.bot_folder_entries(bot_id).map_err(|e| BotError::new(e.to_string()));
                    Box::pin(async move {
                        Ok(listed?
                            .into_iter()
                            .map(|row| BotAllowedEntry {
                                kind: row.kind,
                                id: row.id,
                                bot_id: row.bot_id,
                                what: row.what,
                                created_at: row.created_at,
                                uses: 0,
                                last_used_at: None,
                            })
                            .collect())
                    })
                })
            },
            revoke_folder: {
                let app = app_service.clone();
                Arc::new(move |bot_id: String, folder_id: String| {
                    let revoked = app.revoke_bot_folder(DESKTOP_AUDIENCE_ID, &bot_id, &folder_id);
                    Box::pin(async move { revoked.map_err(|e| BotError::new(e.to_string())) })
                })
            },
            tallies: BotApprovalTallies::new(
                move || profile_for_tallies.clone(),
                Some(Arc::new(move || clock_for_tallies.now_ms())),
            ),
            approvals: Arc::clone(&approvals),
            bot_name: Arc::new(move |bot_id: &str| {
                let store = Arc::clone(&bot_store_for_allow);
                let bot_id = bot_id.to_owned();
                Box::pin(async move { Ok(store.get(&bot_id).ok().flatten().map(|b| b.name)) })
            }),
            connection_name: {
                let stores = Arc::clone(&stores);
                Arc::new(move |id: &str| {
                    let name = super::tools::configured_mcp_servers(&stores)
                        .into_iter()
                        .find(|server| server.id == id)
                        .map(|server| server.name);
                    Box::pin(async move { Ok(name) })
                })
            },
            log: None,
        }));
        drop(decided.set(Arc::downgrade(&allow_list)));

        let models_for_sessions = models.clone();
        let stores_for_tools = Arc::clone(&stores);
        let state_changes = BotStateChanges::default();
        let changes_for_state = state_changes.clone();
        let live_run_changes = state_changes.clone();
        let models_for_session_delete = models.clone();

        let authority = Arc::new(desktop_bot_authority(
            Arc::clone(&bot_store),
            chats_for_authority,
            Arc::clone(&capability_store),
            catalog.clone(),
            Arc::clone(&managed_workspace),
            Arc::clone(&stores),
            inventory_leases,
        ));
        let routine_models = Arc::new(BotRoutineModelService::new(desktop_routine_model_options(RoutineModelDeps {
            profile_dir: profile_dir.to_path_buf(),
            capability_store: Arc::clone(&capability_store),
            bot_store: Arc::clone(&bot_store),
            schedule_store: Arc::clone(&schedule_store),
            tasks: Arc::clone(&real_schedule_store),
            event_routines: event_routines.clone(),
            catalog: catalog.clone(),
            providers: providers.clone(),
            pi_runtime: Arc::clone(&pi_runtime),
            authority: Arc::clone(&authority),
            app_service: app_service.clone(),
            clock: Arc::clone(&clock),
        })));
        let execution_peers: crate::bots::execution_port::PeersOf = Arc::default();
        let base_exec_port: Arc<dyn BotExecutionPort> =
            Arc::new(DesktopBotExecutionPort::new(Arc::new(DesktopBotExecutionDeps {
                routine_models: Arc::clone(&routine_models),
                authority: Arc::clone(&authority),
                app_service: app_service.clone(),
                providers: providers.clone(),
                pi_runtime: Arc::clone(&pi_runtime),
                peers: Arc::clone(&execution_peers),
                routine_host: {
                    let profile = profile_dir.to_path_buf();
                    Arc::new(move || crate::bots::routine_events::host_for_profile(&profile))
                },
            })));
        let reply_clocks = BotSubagentReplyClocks::new();
        let exec_port = reply_clocks.releasing_with(base_exec_port);
        let registries: Arc<Mutex<HashMap<String, DurableRegistry>>> = Arc::default();
        let extension_handles: Arc<Mutex<HashMap<String, BotExtensionRuntimeHandle>>> = Arc::default();
        let tool_ctx_slot: ServicesSlot = Arc::default();
        let compaction_slot: Arc<LateSlot<BotCompactionSteering>> = Arc::default();

        let build_registry = bot_registry_builder(
            Arc::clone(&bot_store),
            Arc::clone(&rule_store),
            Arc::clone(&memory),
            (app_service.clone(), Arc::clone(&authority)),
            (Arc::clone(&stores), Arc::clone(&tool_ctx_slot)),
            Arc::clone(&registries),
            Arc::clone(&extension_handles),
        );
        let capability_for_model = Arc::clone(&capability_store);
        // The live view is built over the session service, whose changes it then follows.
        let live_slot: Arc<LateSlot<SessionBotLiveProjection>> = Arc::default();
        let live_for_state = Arc::clone(&live_slot);
        let authority_for_resume = Arc::clone(&authority);
        let app_for_resume = app_service.clone();
        let registries_for_delete = Arc::clone(&registries);
        let handles_for_delete = Arc::clone(&extension_handles);
        let tool_ctx_for_delete = Arc::clone(&tool_ctx_slot);
        let registries_for_tools = Arc::clone(&registries);
        let handles_for_tools = Arc::clone(&extension_handles);
        let tool_ctx_for_tools = Arc::clone(&tool_ctx_slot);
        let compaction_for_tools = Arc::clone(&compaction_slot);
        let handles_for_compact = Arc::clone(&extension_handles);
        let compaction_for_exec = Arc::clone(&compaction_slot);
        let tool_ctx_for_state = Arc::clone(&tool_ctx_slot);
        let tool_ctx_for_stopped = Arc::clone(&tool_ctx_slot);
        let tool_ctx_for_paused = Arc::clone(&tool_ctx_slot);
        let live_turn_intents = Arc::new(create_bot_turn_intents(None));
        let live_run_starts = create_bot_run_starts();
        let intents_for_resumed = Arc::clone(&live_turn_intents);
        // Cannot fail with the profile lock deferred: every storage problem is reported by the command that meets it.
        #[allow(clippy::expect_used)]
        let execution = create_bot_execution_service(BotExecutionServiceOptions {
            session: BotSessionServiceOptions {
                profile_dir: profile_dir.to_path_buf(),
                config_dir: Some(config_dir.to_path_buf()),
                service_dir: Some(service_dir.clone()),
                models: Arc::new(move |bot_id: &str| models_for_sessions.models_for(bot_id)),
                build_registry: Some(build_registry),
                // The Bot's own saved model; none means the Bot needs one chosen.
                resolve_model: Arc::new(move |bot_id: String| {
                    let choice = capability_for_model.get_bot_model_authority(&bot_id).map_err(|e| e.to_string());
                    Box::pin(async move {
                        Ok(choice?.map(|authority| DurableModelRef {
                            provider: authority.binding.source_provider_id,
                            model_id: authority.binding.source_model_id,
                        }))
                    })
                }),
                known_bot_ids: {
                    let bot_store = Arc::clone(&bot_store);
                    Some(Arc::new(move || {
                        let store = Arc::clone(&bot_store);
                        Box::pin(async move {
                            let bots = store.list().map_err(|e| e.to_string())?;
                            Ok(bots.into_iter().map(|b| b.id).collect())
                        })
                    }))
                },
                after_paused: bot_pause_steps(
                    app_service.clone(),
                    Arc::clone(&legacy_chat_work),
                    Arc::clone(&bot_computers),
                ),
                delete_effects: bot_delete_effects(BotDeleteDeps {
                    peers: Arc::clone(&peers_slot),
                    open_work: Arc::clone(&open_work),
                    deliveries: {
                        let (profile, clock) = (profile_dir.to_path_buf(), Arc::clone(&clock));
                        BotDeliveryLog::new(Arc::new(move || profile.clone()), Arc::new(move || clock.now_ms()))
                    },
                    memory: Arc::clone(&memory),
                    event_routines: event_routines.clone(),
                    models: models.clone(),
                    pi_runtime: Arc::clone(&pi_runtime),
                    schedule_store: Arc::clone(&schedule_store),
                    plans: Arc::clone(&plans),
                    issues: Arc::clone(&issues),
                    allow_list: Arc::clone(&allow_list),
                    rule_store: Arc::clone(&rule_store),
                    bot_computers: Arc::clone(&bot_computers),
                    connection_dismissals: Arc::clone(&connection_dismissals),
                    routine_models: Arc::clone(&routine_models),
                    pending_changes: Arc::clone(&pending_changes),
                    app_service: app_service.clone(),
                    services: Arc::clone(&tool_ctx_slot),
                }),
                on_pause_error: Some(Arc::new(|bot_id, error| {
                    eprintln!("aiden-desktop: Bot {bot_id} pause step failed: {error}");
                })),
                on_deleted: Some(Arc::new(move |bot_id: &str| {
                    models_for_session_delete.forget(bot_id);
                    locked(&registries_for_delete).remove(bot_id);
                    locked(&handles_for_delete).remove(bot_id);
                    if let Some((_, services)) = tool_ctx_for_delete.get() {
                        services.run_ended(bot_id);
                        services.run_stalls.forget(bot_id);
                        services.plan_lifecycle.forget(bot_id);
                        services.waits.forget_bot(bot_id).ok();
                        services.no_update_tracker.clear(bot_id);
                    }
                })),
                now: {
                    let clock = Arc::clone(&clock);
                    Some(Arc::new(move || clock.now_ms()))
                },
            },
            hooks: BotSessionServiceHooks {
                // Notes saved since the last session reach the next prompt.
                on_session_open: Some({
                    let memory = Arc::clone(&memory);
                    Arc::new(move |bot_id| {
                        memory.begin_session(bot_id);
                        Ok(())
                    })
                }),
                defer_profile_lock: true,
                idle_compaction: Some(aiden_bot_runtime::session_compaction::DEFAULT_BOT_IDLE_COMPACTION),
                readmit: Some(Arc::new(move |bot_id: String| {
                    let allowed = canonical_chat_id(&app_for_resume, &bot_id).and_then(|chat_id| {
                        let admission = authority_for_resume
                            .admit(DESKTOP_AUDIENCE_ID, &bot_id, &chat_id)
                            .map_err(|e| e.message)?;
                        let current = admission.revalidate_before_effect().map_err(|e| e.message);
                        admission.release();
                        current
                    });
                    Box::pin(async move { allowed.map_err(|_| "access_changed".to_owned()) })
                })),
                on_state_change: Some(Arc::new(move |bot_id, state| {
                    changes_for_state.notify(bot_id);
                    if let Some(live) = live_for_state.get() {
                        live.notify_state(bot_id, state.clone().into());
                    }
                    let Some((ctx, services)) = tool_ctx_for_state.get() else { return };
                    let ended = services.run_state_changed(bot_id, state, &ctx.sessions, live_for_state.get().as_ref());
                    services.plan_lifecycle.state_changed(bot_id, plan_session_state(state));
                    if ended && matches!(state, BotSessionState::Idle) {
                        services.memory_review.after_reply(bot_id);
                    }
                })),
                on_resumed: Some(Arc::new(move |bot_id| {
                    intents_for_resumed.announce(bot_id, BotTurnIntent::Resuming);
                })),
                on_stopped: Some(Arc::new(move |bot_id| {
                    if let Some((_, services)) = tool_ctx_for_stopped.get() {
                        services.run_ended(bot_id);
                        services.plan_lifecycle.stopped(bot_id);
                    }
                })),
                on_paused: Some(Arc::new(move |bot_id| {
                    if let Some((_, services)) = tool_ctx_for_paused.get() {
                        services.run_ended(bot_id);
                        services.plan_lifecycle.state_changed(bot_id, PlanSessionState::new(PlanSessionKind::Paused));
                    }
                })),
                ..BotSessionServiceHooks::default()
            },
            execution: exec_port,
            compaction: BotExecutionCompactionConfig::default(),
            retry: None,
            execution_blocked: Some(execution_blocked(&tool_ctx_slot)),
            provider_error: Some(provider_error(&tool_ctx_slot)),
            on_background_compaction_enter: None,
            before_compact: Some(Arc::new(move |bot_id, reason, memory_offered, conversation| {
                let handle = locked(&handles_for_compact).get(&bot_id).cloned();
                let steering = compaction_for_exec.get();
                Box::pin(async move {
                    if let Some(handle) = handle {
                        let summary = handle.before_compact(&reason, conversation.as_ref()).await;
                        if summary.is_some() {
                            return Ok(summary);
                        }
                    }
                    if let Some(steering) = steering {
                        let summary = tokio::task::spawn_blocking(move || {
                            run_compaction_steering(&steering, &bot_id, &reason, memory_offered, conversation)
                        })
                        .await
                        .ok()
                        .flatten();
                        return Ok(summary);
                    }
                    Ok(None)
                })
            })),
            per_turn_tools: Some(Arc::new(move || {
                let registries = Arc::clone(&registries_for_tools);
                let handles = Arc::clone(&handles_for_tools);
                let tool_ctx_slot = Arc::clone(&tool_ctx_for_tools);
                let compaction_slot = Arc::clone(&compaction_for_tools);
                Box::pin(async move {
                    let Some(active) = bot_execution_runtime() else {
                        return Ok(Vec::new());
                    };
                    let bot_id = active.claim().bot_id.clone();
                    let Some(registry) = locked(&registries).get(&bot_id).cloned() else {
                        return Ok(Vec::new());
                    };
                    let Some((ctx, services)) = tool_ctx_slot.get() else {
                        return Ok(Vec::new());
                    };
                    services.note_bot_run_progress(&bot_id);
                    let existing = locked(&handles).get(&bot_id).cloned();
                    if let Some(handle) = existing {
                        handle.refresh().await?;
                    } else {
                        let bot_name = ctx
                            .bot_store
                            .get(&bot_id)
                            .ok()
                            .flatten()
                            .map(|b| b.name)
                            .unwrap_or_else(|| "Bot".to_owned());
                        let steering = compaction_slot.get();
                        let (_, handle) =
                            prepare_bot_turn_runtime_inner(&ctx, &services, steering, &bot_id, &bot_name, &registry)
                                .await?;
                        locked(&handles).insert(bot_id.clone(), handle);
                    }
                    Ok(registry.tool_names().into_iter().filter_map(|name| registry.tool(&name)).collect())
                })
            })),
            poll_interval_ms: None,
            now: {
                let clock = Arc::clone(&clock);
                Some(Arc::new(move || clock.now_ms()))
            },
        })
        .expect("create_bot_execution_service should succeed");
        let sessions = execution.session().clone();
        linked_sessions.set(sessions.clone());
        let pause_store = sessions.pause_store();

        let tool_ctx = DesktopBotToolContext {
            profile_dir: profile_dir.to_path_buf(),
            config_dir: config_dir.to_path_buf(),
            pauses: Arc::clone(&pause_store),
            host_env,
            stores: stores_for_tools,
            state_changes,
            bot_store: Arc::clone(&bot_store),
            capability_store: Arc::clone(&capability_store),
            managed_workspace: Arc::clone(&managed_workspace),
            rule_store: Arc::clone(&rule_store),
            plans: Arc::clone(&plans),
            memory: Arc::clone(&memory),
            open_work: Arc::clone(&open_work),
            issues: Arc::clone(&issues),
            app_service: app_service.clone(),
            authority: Arc::clone(&authority),
            catalog: catalog.clone(),
            browser_service: Arc::clone(&browser_service),
            approvals: Arc::clone(&approvals),
            handoffs: Arc::clone(&handoffs),
            questions: Arc::clone(&questions),
            allow_list: Arc::clone(&allow_list),
            bot_computers: Arc::clone(&bot_computers),
            schedule_store: Arc::clone(&schedule_store),
            sessions: sessions.clone(),
            pi_runtime: Arc::clone(&pi_runtime),
            providers: providers.clone(),
            clock: Arc::clone(&clock),
            connection_dismissals: Arc::clone(&connection_dismissals),
        };
        let services = DesktopBotServices::new(&tool_ctx);
        tool_ctx_slot.set((tool_ctx.clone(), Arc::clone(&services)));

        compaction_slot.set(services.compaction_steering.clone());

        let connect_cards = super::connect_cards::ConnectCards {
            stores: Arc::clone(&tool_ctx.stores),
            app_service: tool_ctx.app_service.clone(),
            dismissals: Arc::clone(&services.connection_dismissals),
            services: Arc::downgrade(&services),
        };
        let sessions_for_proj_conv = sessions.clone();
        let sessions_for_proj_state = sessions.clone();
        let sessions_for_proj_quiet = sessions.clone();
        let live_projection = create_session_live_projection(SessionLiveProjectionDeps {
            conversation: Arc::new(move |bot_id: String| {
                let sessions = sessions_for_proj_conv.clone();
                Box::pin(async move {
                    sessions
                        .conversation(&bot_id)
                        .await
                        .map(|c| Arc::new(c) as Arc<dyn aiden_bot_runtime::live_projection::LiveConversationPort>)
                }) as LiveBoxFuture<_>
            }),
            state: Arc::new(move |bot_id: String| {
                let sessions = sessions_for_proj_state.clone();
                Box::pin(async move { sessions.state(&bot_id).await.map(BotLiveSessionState::from) })
                    as LiveBoxFuture<_>
            }),
            question: {
                let questions = Arc::clone(&questions);
                Some(Arc::new(move |bot_id| questions.pending(Some(bot_id)).into_iter().next()))
            },
            handoff: {
                let handoffs = Arc::clone(&handoffs);
                Some(Arc::new(move |bot_id| handoffs.pending(Some(bot_id)).into_iter().next()))
            },
            access_request: {
                let requests = Arc::clone(&services.access_requests);
                Some(Arc::new(move |bot_id| requests.pending(Some(bot_id)).into_iter().next()))
            },
            plan: {
                let plans = Arc::clone(&plans);
                Some(Arc::new(move |bot_id: String| {
                    let plans = Arc::clone(&plans);
                    Box::pin(async move {
                        // The plan store answers from its own worker thread.
                        tokio::task::spawn_blocking(move || plans.current(&bot_id, None).wait().ok().flatten())
                            .await
                            .ok()
                            .flatten()
                    }) as LiveBoxFuture<_>
                }))
            },
            quiet_inputs: Arc::new(move |bot_id: String, ids: Vec<String>| {
                let sessions = sessions_for_proj_quiet.clone();
                Box::pin(async move { sessions.quiet_submissions(&bot_id, &ids).await.map_err(|e| e.message) })
                    as LiveBoxFuture<_>
            }),
            approval_pending: {
                let approvals = Arc::clone(&approvals);
                Some(Arc::new(move |bot_id| !approvals.pending(Some(bot_id)).is_empty()))
            },
            issue_pending: {
                let issues = services.issues.clone();
                Some(Arc::new(move |bot_id: String| {
                    let issues = issues.clone();
                    Box::pin(async move { issues.list(&bot_id, true).is_ok_and(|open| !open.is_empty()) })
                        as LiveBoxFuture<_>
                }))
            },
            now: {
                let clock = Arc::clone(&clock);
                Some(Arc::new(move || clock.now_ms()))
            },
            run_starts: Some(live_run_starts.clone()),
            connect_card_status: {
                let cards = connect_cards.clone();
                Some(Arc::new(move |bot_id: String, card| {
                    let cards = cards.clone();
                    Box::pin(async move {
                        // Reading saved keys and sign-ins can block.
                        tokio::task::spawn_blocking(move || cards.live_status(&bot_id, &card))
                            .await
                            .map_err(|error| error.to_string())
                    }) as LiveBoxFuture<_>
                }))
            },
            schedule: None,
            max_pending: None,
            classify_retry_ms: None,
            new_epoch: None,
            on_run_settled: Some({
                let services = Arc::clone(&services);
                let changes = live_run_changes;
                Arc::new(move |bot_id: String, state| {
                    services.plan_lifecycle.settled(&bot_id, plan_live_state(&state));
                    changes.notify(&bot_id);
                })
            }),
            on_error: Some(Arc::new(|bot_id, error| {
                eprintln!("aiden-desktop: Bot {bot_id} live view report: {error}");
            })),
        });
        live_slot.set(live_projection.clone());
        let live = &live_projection;
        let live_card_stops: Vec<Box<dyn FnOnce() + Send>> = {
            let question =
                questions.on_change(refresh_live(live, |live, bot| async move { live.refresh_question(&bot).await }));
            let handoff =
                handoffs.on_change(refresh_live(live, |live, bot| async move { live.refresh_handoff(&bot).await }));
            let access = services
                .access_requests
                .on_change(refresh_live(live, |live, bot| async move { live.refresh_access_request(&bot).await }));
            let plan =
                plans.on_change(Arc::new(refresh_live(live, |live, bot| async move { live.refresh_plan(&bot).await })));
            let approval =
                approvals.on_change(refresh_live(live, |live, bot| async move { live.refresh_activity(&bot).await }));
            let issue = services
                .issues
                .on_change(refresh_live(live, |live, bot| async move { live.refresh_activity(&bot).await }));
            let bot_access =
                tool_ctx.app_service.on_access_change(Arc::new(refresh_live(live, |live, bot| async move {
                    live.refresh_connect_cards(Some(&bot)).await;
                })));
            vec![
                Box::new(move || question.call()),
                Box::new(move || handoff.call()),
                Box::new(move || access.call()),
                Box::new(move || plan.off()),
                Box::new(move || approval.call()),
                Box::new(issue),
                bot_access,
            ]
        };
        let proj_for_intents = live_projection.clone();
        let disposer =
            wire_bot_live_turn_intents(&live_turn_intents, Arc::new(move || Arc::new(proj_for_intents.clone()) as _));

        let runtime = Arc::new(Self {
            profile_dir: profile_dir.to_path_buf(),
            config_dir: config_dir.to_path_buf(),
            mutation_gate,
            async_mutation_gate,
            bot_store,
            capability_store,
            managed_workspace,
            lifecycle_journal,
            chats: shared_chats,
            avatar_store,
            pause_store,
            rule_store,
            plans,
            memory,
            open_work,
            issues,
            connection_dismissals,
            pending_changes,
            app_service,
            models,
            model_stream,
            providers,
            pi_runtime,
            browser,
            catalog,
            authority,
            routine_models,
            schedule_store,
            legacy_chat_work,
            browser_service,
            approvals,
            handoffs,
            questions,
            allow_list,
            execution,
            sessions,
            live_projection,
            live_turn_intents,
            live_run_starts,
            starter: OnceLock::new(),
            remote_feed: OnceLock::new(),
            startup: BotStartup::default(),
            live_intents_disposer: Mutex::new(Some(Box::new(move || {
                disposer();
                live_card_stops.into_iter().for_each(|stop| stop());
            }))),
            event_routines,
            bot_computers,
            computer_handoff: OnceLock::new(),
            services,
            tool_ctx,
            remote: remote_slot,
            peers: peers_slot,
            registries,
            #[cfg(any(test, debug_assertions))]
            composio_watch_inspector: Mutex::new(None),
            extension_handles,
            connection_listener: Mutex::default(),
            remote_cards: Mutex::default(),
            untie: Box::new(move || {
                linked_sessions.clear();
                tool_ctx_slot.clear();
                compaction_slot.clear();
                live_slot.clear();
            }),
        });
        runtime.services.attach_runtime(&runtime);
        drop(execution_peers.set(Arc::downgrade(&runtime)));
        runtime.services.set_banner_sink(Some(Arc::new(DesktopBotBannerSink { env: env.clone() })));
        runtime.services.set_peer_host(Some(super::peer_tool_host::peer_tool_host(&runtime)));
        let bots = Arc::clone(&runtime.bot_store);
        let homes = Arc::clone(&runtime.managed_workspace);
        runtime.bot_computers.reconcile(BotRuntimeHooks {
            inventory_changed: Arc::new(move || {
                leases_for_computers.invalidate(BotRuntimeInventoryMutation::InventoryChanged);
            }),
            bot_name: Arc::new(move |bot_id| bots.get(bot_id).ok().flatten().map(|bot| bot.name)),
            bot_home: Arc::new(move |bot_id| {
                let home = homes.resolve(bot_id).map_err(|error| error.to_string())?;
                Ok(PathBuf::from(home.home_path))
            }),
            migration_notes: Arc::new(super::computers::MemoryMigrationNotes(Arc::clone(&runtime.memory))),
        });
        runtime
    }

    /// Run an async mutation serialized on the unified Bot mutation gate shared with
    /// [`BotApplicationService`], `BotHandlers`, and Remote Access.
    pub async fn with_bot_mutation<T, F, Fut>(&self, bot_id: &str, operation: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        self.async_mutation_gate.run(bot_id, operation).await
    }

    /// Run real Bot health checks (session state, model binding, provider sign-in, connections,
    /// and Bot computer status) and store the resulting report.
    pub fn check_bot_health(
        &self,
        bot_id: &str,
        trigger: BotHealthTrigger,
        routine_id: Option<&str>,
    ) -> BotHealthReport {
        self.services.check_bot_health(&self.tool_ctx, bot_id, trigger, routine_id)
    }

    /// Re-arm routine preflight timers against the current routine list.
    pub fn rearm_routine_preflight(&self) -> Result<(), String> {
        self.services.routine_preflight.rearm()
    }

    /// Build a Bot's tool assembly (`create_bot_tool_assembly` + `suggest_connection_candidate` +
    /// `aiden-bot-computers` `computer` & `computer_shell` tools), install its extension runtime
    /// exclusively through `BotExtensionRuntimeConfig::for_assembly`, and `handle.refresh()` before a turn.
    pub async fn prepare_bot_turn_runtime(
        &self,
        bot_id: &str,
        bot_name: &str,
        registry: &DurableRegistry,
    ) -> Result<BotToolAssembly, String> {
        let (assembly, handle) = prepare_bot_turn_runtime_inner(
            &self.tool_ctx,
            &self.services,
            Some(self.services.compaction_steering.clone()),
            bot_id,
            bot_name,
            registry,
        )
        .await?;
        locked(&self.extension_handles).insert(bot_id.to_owned(), handle);
        Ok(assembly)
    }

    /// Build the current Bot capability catalog snapshot with the notice the person answered.
    pub fn capability_catalog_snapshot(
        &self,
    ) -> Result<aiden_bots::capability::catalog_core::BotCapabilityCatalogSnapshot, String> {
        // A start that failed is tried again here rather than leaving Bots unusable until a restart.
        self.app_service.initialize().map_err(|e| e.to_string())?;
        self.catalog.audience_snapshot(DESKTOP_AUDIENCE_ID)
    }

    /// Override the Composio watch inspection handler (used by e2e tests mirroring TS `ipcMain.handle`).
    #[cfg(any(test, debug_assertions))]
    pub fn set_composio_watch_inspector(&self, inspector: Option<ComposioWatchInspector>) {
        *locked(&self.composio_watch_inspector) = inspector;
    }

    /// Run an explicit Settings Composio metadata check (`calendar_read = false`) or Calendar read
    /// check (`calendar_read = true`) via `aiden_bot_routine_events`.
    pub fn inspect_composio_watch(
        &self,
        configured: Option<aiden_mcp::server::McpServer>,
        calendar_read: bool,
    ) -> Result<String, String> {
        #[cfg(any(test, debug_assertions))]
        if let Some(inspector) = locked(&self.composio_watch_inspector).clone() {
            return inspector(calendar_read);
        }
        let checked_at = aiden_core::SystemClock::new().now_ms();
        let code = if configured.is_some() { "inspection_failed" } else { "not_configured" };
        if calendar_read {
            let public = public_composio_calendar_read_check_result(&ComposioCalendarReadCheckPublicResult {
                available: false,
                checked_at,
                status: "unavailable".to_owned(),
                code: code.to_owned(),
                message: String::new(),
            });
            Ok(public.message)
        } else {
            let public = public_composio_watch_probe_result(&ComposioWatchProbeResult {
                available: false,
                checked_at,
                status: "unavailable".to_owned(),
                code: code.to_owned(),
                private_proof: None,
            });
            Ok(public.message)
        }
    }

    /// Attach the launch environment and start following Bot messages once the app runs.
    pub fn attach_host(&self, env: BotHostEnv, remote: Arc<DesktopRemoteHost>) {
        self.remote.set(remote);
        if self.tool_ctx.host_env.set(env).is_ok() {
            self.startup.follow_messages(Arc::clone(&self.services.message_lifecycle));
        }
    }

    /// A connect card a phone shows as pending turns Connected once the app is set up here. The
    /// listener lives as long as the registry; the handle has nothing to release.
    pub(super) fn refreshing_remote_cards(
        &self,
        sessions: AidenRemoteBotSessionService,
    ) -> Arc<AidenRemoteBotSessionService> {
        let sessions = Arc::new(sessions);
        *locked(&self.remote_cards) = Arc::downgrade(&sessions);
        let (follower, tasks) = (Arc::downgrade(&sessions), super::peers::runtime_handle());
        drop(self.services.mcp_manager().status_registry().subscribe(move |_| {
            if let Some(sessions) = follower.upgrade() {
                tasks.spawn(async move { sessions.refresh_connect_cards().await });
            }
        }));
        sessions
    }

    /// `refreshConnectCards`: an app was saved, turned off, removed, signed out or lost its key, so
    /// every open chat, here and on a phone, looks its connect cards up again.
    pub fn refresh_connect_cards(&self) {
        let tasks = super::peers::runtime_handle();
        let live = self.live_projection.clone();
        tasks.spawn(async move { live.refresh_connect_cards(None).await });
        if let Some(phones) = locked(&self.remote_cards).upgrade() {
            tasks.spawn(async move { phones.refresh_connect_cards().await });
        }
    }

    /// Attach desktop's shared OAuth/secret-aware [`McpManager`] to both Bot services and catalog.
    pub fn set_mcp_manager(&self, manager: Arc<McpManager>) {
        self.services.set_mcp_manager(Arc::clone(&manager));
        // An app that was connected or signed in turns its card Connected in every open chat.
        let refresh =
            refresh_live(&self.live_projection, |live, _| async move { live.refresh_connect_cards(None).await });
        let listener = manager.status_registry().subscribe(move |status| refresh(&status.server_id));
        if let Some(earlier) = locked(&self.connection_listener).replace(listener) {
            earlier.unsubscribe();
        }
        self.catalog.set_mcp_manager(manager);
    }

    /// Bind every Bot's turns to the person's hooks, approval mode and rules.
    pub(crate) fn set_person_rules(&self, rules: super::hooks::BotPersonRules) {
        drop(self.services.person_rules.set(rules));
    }

    /// Attach desktop's live `PiRuntime` once `App::start` initializes it.
    pub fn set_pi_runtime(&self, pi: PiRuntime) {
        *locked(&self.pi_runtime) = Some(pi);
        self.catalog.invalidate_providers();
    }

    /// Lets go of the attached model runtime and of the background timers' runtime, and unties the
    /// services that hold each other.
    pub fn detach(&self) {
        // Done already, unless this is a crash.
        self.stop_listening();
        self.forget_sessions();
        self.execution.abandon();
        self.live_projection.abandon();
        (self.untie)();
        drop(locked(&self.pi_runtime).take());
        self.remote.clear();
        self.catalog.detach();
        self.handoffs.close();
        self.services.detach();
    }

    /// Ends the live turn-intent subscriptions and the background watchers. Nothing is written.
    fn stop_listening(&self) {
        if let Some(dispose) = locked(&self.live_intents_disposer).take() {
            dispose();
        }
        if let Some(listener) = locked(&self.connection_listener).take() {
            listener.unsubscribe();
        }
        self.services.shutdown();
    }

    fn forget_sessions(&self) {
        locked(&self.extension_handles).clear();
        locked(&self.registries).clear();
    }

    /// Tear down live turn-intent subscriptions, background timers, extension handles, and the Bot
    /// session host lock cleanly on shutdown.
    pub fn shutdown(&self) {
        self.stop_listening();
        self.forget_sessions();
        let execution = self.execution.clone();
        if let Ok(handle) = std::thread::Builder::new().name("aiden-bots-shutdown".to_owned()).spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                drop(rt.block_on(execution.shutdown()));
            }
        }) {
            drop(handle.join());
        }
    }
}

fn run_compaction_steering(
    steering: &BotCompactionSteering,
    bot_id: &str,
    reason: &str,
    memory_offered: bool,
    conversation: Option<DurableConversation>,
) -> Option<String> {
    let mem_conv: Option<Arc<dyn MemoryConversation>> = conversation.map(|c| {
        Arc::new(aiden_bot_runtime::bot_compaction::DurableMemoryConversation(c)) as Arc<dyn MemoryConversation>
    });
    let entries = mem_conv.as_ref().map(|c| c.entries()).unwrap_or_default();
    let messages: Vec<MemoryMessage> = entries.iter().filter_map(|e| e.model.as_ref()).flatten().cloned().collect();
    let compaction =
        BotCompaction { reason: reason.to_owned(), entries, messages, first_kept: None, instructions: None };
    let offer = BotCompactionOffer { memory_offered, conversation: mem_conv };
    let context = CompactionContext::default();
    steering(bot_id, &compaction, &offer, &context).ok().flatten().map(|s| s.summary)
}

/// `bot_memory` writes only this Bot's own memory and `bot_recall` reads only its own conversation:
/// neither needs access or approval, so both join the tools after the access policy has filtered them
/// and answer to the memory ingress instead.
fn offer_memory_and_recall(config: &mut BotExtensionRuntimeConfig, ctx: &DesktopBotToolContext, bot_id: &str) {
    if let Some(assembled) = config.current_tools.take() {
        let memory: Arc<dyn BotMemoryAccess> = Arc::new(RuntimeMemoryAccess(Arc::clone(&ctx.memory)));
        let options = memory_tool_options(ctx, bot_id);
        let own = [
            BotToolCandidate::new(bot_memory_agent_tool(bot_id, memory, options), Some(BotToolReplay::Safe)),
            recall_candidate(bot_id, &ctx.sessions),
        ];
        config.current_tools = Some(Arc::new(move || {
            let (assembled, own) = (assembled(), own.clone());
            Box::pin(async move {
                let mut tools = assembled.await?;
                tools.extend(own);
                Ok(tools)
            })
        }));
    }
    let check = Arc::clone(&config.check_policy);
    config.check_policy = Arc::new(move |call| {
        if matches!(call.tool_name.as_str(), BOT_MEMORY_TOOL_NAME | BOT_RECALL_TOOL_NAME) {
            return Box::pin(async { Ok(BotRuntimePolicyDecision::Allow { approval: None }) });
        }
        check(call)
    });
    if let Some(allows) = config.turn_allows.take() {
        let owner = bot_id.to_owned();
        config.turn_allows = Some(Arc::new(move |name, request_ids| {
            let base = Arc::clone(&allows);
            let peer = bot_execution_scope(Some(&owner)).is_some_and(|run| run.claim.request_id.starts_with("peer:"));
            let allowed = with_bot_memory_ingress_for(
                Arc::new(move |name, ids| {
                    let ids: Vec<Option<String>> = ids.iter().map(|id| id.map(str::to_owned)).collect();
                    base(name, &ids)
                }),
                peer,
            );
            let ids: Vec<Option<&str>> = request_ids.iter().map(Option::as_deref).collect();
            allowed(name, &ids)
        }));
    }
}

async fn prepare_bot_turn_runtime_inner(
    ctx: &DesktopBotToolContext,
    services: &Arc<DesktopBotServices>,
    compaction_steering: Option<BotCompactionSteering>,
    bot_id: &str,
    bot_name: &str,
    registry: &DurableRegistry,
) -> Result<(BotToolAssembly, BotExtensionRuntimeHandle), String> {
    require_bot_protected_roots()?;
    let name_owned = bot_name.to_owned();
    let app_for_admit = ctx.app_service.clone();
    let auth_for_admit = Arc::clone(&ctx.authority);
    let rules_store = Arc::clone(&ctx.rule_store);
    let clock_for_assembly = Arc::clone(&ctx.clock);
    let mut ports = BotToolAssemblyPorts {
        allow_list: Some(Arc::clone(&ctx.allow_list) as _),
        admit: Arc::new(move |bot_id: String| {
            let app = app_for_admit.clone();
            let authority = Arc::clone(&auth_for_admit);
            Box::pin(async move {
                let chat_id = canonical_chat_id(&app, &bot_id)?;
                let admitted = authority.admit(DESKTOP_AUDIENCE_ID, &bot_id, &chat_id).map_err(|e| e.message)?;
                Ok(Arc::new(DesktopBotAdmission::new(admitted))
                    as Arc<dyn aiden_bot_runtime::bot_tool_assembly::BotAdmission>)
            })
        }),
        sources: Arc::new(DesktopBotToolSources::new(ctx.clone(), Arc::clone(services))),
        rules: Some(Arc::new(move |bot_id: &str| rules_store.rules(bot_id).map_err(|e| e.to_string()))),
        bot_name: Some(Arc::new(move |_bot_id: &str| Ok(Some(name_owned.clone())))),
        routines_go_ahead: None,
        approval_mode: None,
        plans: Some(Arc::clone(&ctx.plans) as _),
        page_rules: None,
        judge: Some(services.approval_judge.clone()),
        now: Some(Arc::new(move || clock_for_assembly.now_ms())),
    };
    if let Some(rules) = services.person_rules.get() {
        rules.bind_approvals(&mut ports, &ctx.stores);
    }
    let assembly = create_bot_tool_assembly(ports);
    let profile_for_reads = ctx.profile_dir.clone();
    assembly.set_routine_approved_read_actions(Some(Arc::new(move |bot_id, task_id| {
        Ok(super::routine_events::host_for_profile(&profile_for_reads)
            .and_then(|host| host.routines().approved_read_actions(bot_id, task_id)))
    })));
    let approvals = Arc::clone(&ctx.approvals);
    let mut config = BotExtensionRuntimeConfig::for_assembly(
        bot_id,
        &assembly,
        Arc::new(move |req| {
            let approvals = Arc::clone(&approvals);
            Box::pin(async move { approvals.request(req).await.map_err(|e| e.to_string()) })
        }),
    );
    config.bot_name = Some(bot_name.to_owned());
    if let Some(rules) = services.person_rules.get() {
        rules.bind_hooks(&mut config, &ctx.managed_workspace);
    }
    if let Some(steering) = compaction_steering {
        config.before_compact = Some(Arc::new(move |bot_id, reason, memory_offered, conversation| {
            let steering = steering.clone();
            Box::pin(async move {
                let summary = tokio::task::spawn_blocking(move || {
                    run_compaction_steering(&steering, &bot_id, &reason, memory_offered, conversation)
                })
                .await
                .ok()
                .flatten();
                Ok(summary)
            })
        }));
    }
    offer_memory_and_recall(&mut config, ctx, bot_id);
    config.prompt_tail = Some({
        let (open_work, memory, bot_id) = (Arc::clone(&ctx.open_work), Arc::clone(&ctx.memory), bot_id.to_owned());
        Arc::new(move |tool_names: &[String]| {
            // Open work and the person's memory edits change between turns, so they follow the input.
            let tail = bot_open_work_prompt_tail(tool_names, || open_work.tool_snapshot(&bot_id));
            let text = with_bot_memory_edits(&tail, &memory.take_edits(&bot_id));
            Box::pin(async move { Ok(text) })
        })
    });
    let handle = install_bot_extension_runtime(registry, config).await?;
    handle.refresh().await?;
    Ok((assembly, handle))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use aiden_bot_runtime::bot_execution_issues::BotExecutionBlockKind;
    use aiden_bot_runtime::durable_harness::DurableRegistry;
    use aiden_bots::application_service::{AppBotAccessUpdate, CreateBotApplicationInput};
    use aiden_bots::types::{BotCreateInput, BotUpdateInput};
    use aiden_core::Platform;

    use super::*;
    use crate::app::{App, AppPaths, LaunchEnv};

    fn test_app_with_bot() -> (tempfile::TempDir, App, aiden_bots::types::BotDefinition) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths {
            user_data: tmp.path().join("user-data"),
            config_dir: tmp.path().join("config"),
            home: tmp.path().to_path_buf(),
        };
        let env = LaunchEnv {
            platform: Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        let mut app = App::new(paths, env);
        crate::providers::save_provider(
            &app.services.stores,
            &aiden_provider_prefs::types::Provider {
                id: "custom:box".to_owned(),
                kind: "openai".to_owned(),
                label: "Box".to_owned(),
                base_url: "http://127.0.0.1:8080/v1".to_owned(),
                models: vec!["local-model".to_owned()],
                default_model: Some("local-model".to_owned()),
                deployment: Some("local".to_owned()),
                ..Default::default()
            },
        )
        .expect("save the local provider");
        app.reload_providers();
        let runtime = &app.services.bots.runtime;
        runtime.app_service.initialize().expect("app_service initialize");
        runtime.attach_host(
            BotHostEnv { home: app.paths.home.clone(), child_env: Vec::new() },
            Arc::clone(&app.services.remote),
        );
        app.services.bots.acknowledge_notice("continue_full", false).expect("the full access notice is accepted");
        let catalog = runtime.capability_catalog_snapshot().expect("catalog snapshot");
        let (provider_id, model_id) = catalog
            .catalog
            .providers
            .iter()
            .find_map(|p| p.models.first().map(|m| (p.id.clone(), m.id.clone())))
            .expect("the saved local provider is in the Bot catalog");
        let bot = runtime
            .app_service
            .create_bot(CreateBotApplicationInput {
                audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                bot_id: None,
                bot: BotCreateInput::new("Tool Bot", "Help the user with tools."),
                access: Some(AppBotAccessUpdate {
                    access_mode: "full".to_owned(),
                    catalog_revision: catalog.catalog.revision,
                    confirmed_foreground: Some(true),
                    provider_id: Some(provider_id),
                    model_id: Some(model_id),
                    vision_model: None,
                    web_search_enabled: None,
                    custom: None,
                }),
                grant_full_web_search: false,
                preset_id: None,
                source: None,
            })
            .expect("create_bot");
        (tmp, app, bot)
    }

    /// The middle of a wide photo is kept, in both kinds the picker takes, and a file that isn't the
    /// kind or size it says it is is refused.
    #[test]
    fn bot_photos_are_decoded_as_declared_center_cropped_and_re_encoded() {
        use aiden_bots::avatar_store::{
            BotAvatarDimensions, BotAvatarNormalizer, BotAvatarSource, BotAvatarSourceMimeType,
        };
        let normalizer = super::DesktopAvatarNormalizer;
        // Red edges around a blue middle square.
        let wide = image::RgbImage::from_fn(192, 64, |x, _| {
            if (64..128).contains(&x) { image::Rgb([20, 20, 220]) } else { image::Rgb([220, 20, 20]) }
        });
        let encode = |format| {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(wide.clone()).write_to(&mut out, format).expect("encode");
            out.into_inner()
        };
        let size = BotAvatarDimensions { width: 192, height: 64 };
        for (mime_type, format) in [
            (BotAvatarSourceMimeType::ImagePng, image::ImageFormat::Png),
            (BotAvatarSourceMimeType::ImageJpeg, image::ImageFormat::Jpeg),
        ] {
            let source = BotAvatarSource { mime_type, bytes: encode(format) };
            let png = normalizer.normalize(&source, size).expect("a real photo");
            let saved = image::load_from_memory_with_format(&png, image::ImageFormat::Png).expect("PNG").to_rgb8();
            assert_eq!(saved.dimensions(), (512, 512));
            for x in [40, 256, 470] {
                let pixel = saved.get_pixel(x, 256);
                assert!(pixel[2] > 180 && pixel[0] < 70, "only the middle is kept, got {pixel:?} at {x}");
            }
            let lied = BotAvatarDimensions { width: 64, height: 64 };
            assert!(normalizer.normalize(&source, lied).is_err(), "the container's size must be the picture's");
        }
        let mislabeled =
            BotAvatarSource { mime_type: BotAvatarSourceMimeType::ImagePng, bytes: encode(image::ImageFormat::Jpeg) };
        assert!(normalizer.normalize(&mislabeled, size).is_err(), "a JPEG is not a PNG");
    }

    #[test]
    fn live_bot_turn_prepares_and_executes_real_assembled_tools() {
        let (_tmp, app, bot) = test_app_with_bot();
        let runtime = Arc::clone(&app.services.bots.runtime);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            let registry = DurableRegistry::new();
            let _assembly = runtime
                .prepare_bot_turn_runtime(&bot.id, &bot.name, &registry)
                .await
                .expect("prepare_bot_turn_runtime must succeed with real admission and sources");
            let names = registry.tool_names();
            assert!(names.iter().any(|n| n == "bot_memory"), "bot_memory must be assembled: {names:?}");
            assert!(names.iter().any(|n| n == "bot_recall"), "bot_recall must be assembled: {names:?}");
            assert!(names.iter().any(|n| n == "ask_user_question"), "ask_user_question must be assembled: {names:?}");
            assert!(names.iter().any(|n| n == "propose_plan"), "propose_plan must be assembled: {names:?}");
            assert!(names.iter().any(|n| n == "open_work"), "open_work must be assembled: {names:?}");

            // Verify the real assembled `bot_memory` tool is registered and `runtime.memory` persists notes.
            assert!(registry.tool("bot_memory").is_some(), "bot_memory tool registered");
            runtime.sessions.conversation(&bot.id).await.expect("the Bot's conversation opens");
            let write = runtime.memory.apply(
                &bot.id,
                aiden_bots::memory::BotMemoryTarget::Memory,
                &[aiden_bots::memory::BotMemoryOperation::Add {
                    content: "Prefers espresso in the morning.".to_owned(),
                }],
                &Default::default(),
            );
            assert!(write.is_ok(), "bot_memory execution should succeed: {write:?}");
            let snap = runtime.memory.snapshot(&bot.id).expect("memory snapshot");
            assert!(
                snap.stores.memory.texts.iter().any(|e| e.contains("espresso")),
                "saved memory note must appear in snapshot"
            );
        });
    }

    #[test]
    fn every_tool_of_a_bot_is_declared_as_main_declares_it() {
        let (_tmp, app, bot) = test_app_with_bot();
        let runtime = Arc::clone(&app.services.bots.runtime);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            let registry = DurableRegistry::new();
            let _assembly =
                runtime.prepare_bot_turn_runtime(&bot.id, &bot.name, &registry).await.expect("the Bot's turn");
            let mut wrong = Vec::new();
            // Declared for the folders this Bot has: aiden-bots compares these with main's.
            let of_folders = ["read_file", "list_dir", "glob", "grep", "edit_file", "write_file"];
            for name in registry.tool_names().into_iter().filter(|name| !of_folders.contains(&name.as_str())) {
                let tool = registry.tool(&name).expect("a named tool");
                let parameters = aiden_json::parse(&tool.parameters.to_string()).expect("a schema");
                let mut description = tool.description.clone();
                if name == "load_tools" {
                    // It ends with the list of what this turn holds back.
                    let words = description.split("\n- ").next().expect("the words").to_owned();
                    description = format!("{words}\n- example: An example.");
                }
                wrong.extend(aiden_testkit::published_nowhere(&name, &description, &parameters));
            }
            use aiden_bot_computers as bot_computers;
            // What this Bot is not offered: a routine's own tools and the computer.
            let declared = [
                (
                    bot_computers::computer_shell_tool::BOT_COMPUTER_SHELL_TOOL_DESCRIPTION.to_owned(),
                    "computer_shell",
                    bot_computers::computer_shell_tool::bot_computer_shell_parameters_schema(),
                ),
                (
                    bot_computers::computer_tool::bot_computer_tool_description(true),
                    "computer",
                    bot_computers::computer_tool::bot_computer_parameters_schema(),
                ),
            ];
            for (description, name, parameters) in declared {
                let parameters = aiden_json::parse(&parameters.to_string()).expect("a schema");
                wrong.extend(aiden_testkit::published_nowhere(name, &description, &parameters));
            }
            let wake_up = aiden_bots::wake_ups::wake_up_tool_declaration();
            let follow_up = aiden_bots::commitments::note_follow_up_tool_declaration();
            let notes = aiden_bots::routine_notes::routine_notes_tool_declaration();
            let whole = |tool: &serde_json::Value| {
                (tool["name"].clone(), tool["description"].clone(), tool["parameters"].clone())
            };
            let wake_up = (wake_up.name.into(), wake_up.description.into(), wake_up.parameters);
            for (name, description, parameters) in [wake_up, whole(&follow_up), whole(&notes)] {
                let parameters = aiden_json::parse(&parameters.to_string()).expect("a schema");
                let (name, description) = (name.as_str().expect("a name"), description.as_str().expect("words"));
                wrong.extend(aiden_testkit::published_nowhere(name, description, &parameters));
            }
            assert!(wrong.is_empty(), "{} {:?}\n{}", wrong.len(), registry.tool_names(), wrong.join("\n"));
        });
    }

    #[test]
    fn bot_application_service_and_async_mutation_gate_mutually_exclude() {
        let (_tmp, app, bot) = test_app_with_bot();
        let runtime = Arc::clone(&app.services.bots.runtime);
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            let guard = runtime.async_mutation_gate.enter(&bot.id).await;
            let finished = Arc::new(AtomicBool::new(false));
            let finished_clone = Arc::clone(&finished);
            let app_service = runtime.app_service.clone();
            let bot_id = bot.id.clone();

            let bot_revision = bot.revision.clone();
            let bot_instructions = bot.instructions.clone();
            let bot_avatar = bot.avatar;
            let handle = std::thread::spawn(move || {
                let updated = app_service
                    .update_bot(&BotUpdateInput {
                        id: bot_id,
                        expected_revision: bot_revision,
                        name: "Renamed Under Gate".to_owned(),
                        description: None,
                        instructions: bot_instructions,
                        avatar: bot_avatar,
                        chat_activity: None,
                        interruptions: None,
                        self_wake_ups: None,
                        accepts_bot_messages: None,
                        messages_other_bots: None,
                        thinking_level: None,
                    })
                    .expect("update_bot should succeed once gate is released");
                finished_clone.store(true, Ordering::SeqCst);
                updated
            });

            tokio::time::sleep(Duration::from_millis(80)).await;
            assert!(
                !finished.load(Ordering::SeqCst),
                "BotApplicationService::update_bot must wait while AsyncBotMutationGate holds the Bot lane"
            );

            drop(guard);
            let updated = tokio::task::spawn_blocking(move || handle.join().expect("join")).await.expect("blocking");
            assert!(finished.load(Ordering::SeqCst));
            assert_eq!(updated.name, "Renamed Under Gate");
        });
    }

    #[test]
    fn deleting_a_bot_removes_its_deliveries_and_browser_workspace() {
        let (_tmp, app, bot) = test_app_with_bot();
        let runtime = &app.services.bots.runtime;
        let (profile, clock) = (runtime.profile_dir.clone(), Arc::clone(&runtime.tool_ctx.clock));
        let deliveries = BotDeliveryLog::new(Arc::new(move || profile.clone()), Arc::new(move || clock.now_ms()));
        let outcome = runtime
            .services
            .delivery_funnel
            .deliver(&aiden_bots::delivery::BotDeliveryInput {
                bot_id: bot.id.clone(),
                class: aiden_bots::delivery::BotDeliveryClass::RoutineResult,
                required_capability: None,
                dedupe_key: "message:1".to_owned(),
                title: "Report".to_owned(),
                body: "Done.".to_owned(),
                status: "succeeded".to_owned(),
                routine_task: None,
                request_id: None,
                chat_id: None,
                quiet: None,
                publication: None,
            })
            .expect("real delivery funnel must deliver cleanly");
        assert!(
            matches!(
                outcome,
                aiden_bots::delivery::BotDeliveryOutcome::Sent | aiden_bots::delivery::BotDeliveryOutcome::Deferred
            ),
            "{outcome:?}"
        );
        assert_eq!(deliveries.list(&bot.id).expect("deliveries").len(), 1);
        aiden_bots::browser::register_bot_browser_workspace("space-of-deleted-bot", &bot.id).expect("registered");

        let (sessions, id) = (runtime.sessions.clone(), bot.id.clone());
        crate::bots::peers::run_sync(async move { sessions.delete_bot(&id).await }).expect("the Bot is deleted");

        assert!(deliveries.list(&bot.id).expect("deliveries").is_empty());
        aiden_bots::browser::register_bot_browser_workspace("space-of-deleted-bot", "another-bot")
            .expect("the deleted Bot no longer holds the browser workspace");
        aiden_bots::browser::forget_bot_browser_workspace("another-bot");
        assert!(runtime.app_service.bot_access(&bot.id).is_err(), "its access went with it");
    }

    #[test]
    fn commitments_proposer_pumps_waiting_commitment_into_routine_proposal() {
        let (_tmp, app, bot) = test_app_with_bot();
        let runtime = Arc::clone(&app.services.bots.runtime);
        let tomorrow_secs = (runtime.tool_ctx.clock.now_ms() / 1_000) + 86_400;
        let tomorrow = aiden_schedule::tz::to_local_datetime(&aiden_schedule::tz::system_timezone(), tomorrow_secs)
            .expect("tomorrow date")
            .date()
            .to_string();
        let added = runtime
            .services
            .commitments
            .add(&bot.id, "Check invoice payment", &tomorrow, Some("09:30"))
            .expect("add commitment");
        assert!(added.is_ok(), "commitment must be accepted: {added:?}");

        runtime.services.learning.pump(&bot.id).expect("pump commitments");
        let list = runtime.services.commitments.list(&bot.id);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].status, aiden_bots::commitments::BotCommitmentStatus::Proposed);
        assert!(list[0].proposal_id.is_some(), "proposer must link a real proposal id");
    }

    #[test]
    fn plan_lifecycle_compaction_memory_review_execution_issues_watchdog_and_preflight() {
        let (_tmp, app, bot) = test_app_with_bot();
        let runtime = Arc::clone(&app.services.bots.runtime);
        // The Bot's default quiet hours would hold the notice below when this test runs at night.
        let mut awake = aiden_bots::types::default_bot_interruptions();
        awake.quiet_hours.enabled = false;
        app.services.bots.update_bot(&bot.id, |input| input.interruptions = Some(awake)).expect("quiet hours off");
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("rt");

        rt.block_on(async {
            // 1. Plan lifecycle: Running -> Idle / stopped invokes plan_lifecycle cleanly.
            runtime.services.plan_lifecycle.state_changed(&bot.id, PlanSessionState::new(PlanSessionKind::Running));
            runtime.services.plan_lifecycle.state_changed(&bot.id, PlanSessionState::new(PlanSessionKind::Idle));
            runtime.services.plan_lifecycle.stopped(&bot.id);

            // 2. Compaction steering is attached on prepare_bot_turn_runtime and admits the Bot.
            let conv = runtime.sessions.conversation(&bot.id).await.expect("conversation");
            let registry = DurableRegistry::new();
            let _assembly = runtime
                .prepare_bot_turn_runtime(&bot.id, &bot.name, &registry)
                .await
                .expect("prepare_bot_turn_runtime");
            let handle = locked(&runtime.extension_handles).get(&bot.id).cloned().expect("extension handle");
            let _ = handle.before_compact("threshold", Some(&conv)).await;

            // 3. Background memory review opens the real Bot conversation and admits (no stub error).
            let review_outcome = runtime.services.memory_review.run_now(&bot.id);
            assert!(
                !format!("{review_outcome:?}").contains("No open Bot conversation"),
                "memory review must use real conversation: {review_outcome:?}"
            );

            // 4. Execution issues reports blocked execution into services.issues (visible in bots:issues:list).
            let binding = runtime
                .capability_store
                .get_bot_model_authority(&bot.id)
                .expect("model auth")
                .expect("bound model")
                .binding;
            let claim = aiden_bots::routine_models::BotExecutionClaim {
                version: 1,
                id: "claim-1".to_owned(),
                bot_id: bot.id.clone(),
                request_id: "req-1".to_owned(),
                bot_incarnation: bot.created_at.to_string(),
                routine_id: None,
                routine_incarnation: None,
                config_revision: None,
                primary: aiden_bots::routine_models::BotExecutionModelChoice {
                    binding,
                    thinking_level: "off".to_owned(),
                },
                fallback: None,
                vision: None,
                actual: "primary".to_owned(),
                fallback_reason: None,
                admitted_at: 1,
                started_at: None,
                submission_id: None,
                scheduled_for: None,
                timezone: None,
                trigger_kind: None,
                connector_server_id: None,
                connector_restriction: None,
                root: aiden_bots::peers::authority::BotPeerRootBudget {
                    bot_id: bot.id.clone(),
                    request_id: "req-1".to_owned(),
                    routine_run_id: None,
                },
                peer: None,
                peer_root: None,
                delivery_quiet: None,
            };
            let card_shown = || {
                let open = runtime.services.issues.list(&bot.id, true).expect("list issues");
                open.iter().any(|issue| issue.dedupe_key == "execution:claim-1")
            };
            // Each block first gets a quiet retry; the card shows once those are used up.
            let quiet_tries = aiden_bot_runtime::bot_execution_issues::BOT_EXECUTION_RETRY_DELAYS_MS.len();
            for attempt in 0..=quiet_tries {
                assert!(!card_shown(), "a quiet retry is still due after {attempt} blocks");
                runtime
                    .services
                    .execution_issues
                    .blocked(&bot.id, &claim, "Model temporarily unavailable", BotExecutionBlockKind::Unavailable, None)
                    .await
                    .expect("report blocked execution");
            }
            assert!(card_shown(), "a run that stays blocked must reach the person");
            // Dismissing the run through the execution port clears its card.
            let peers: crate::bots::execution_port::PeersOf = Arc::default();
            assert!(peers.set(Arc::downgrade(&runtime)).is_ok());
            let port = DesktopBotExecutionPort::new(Arc::new(DesktopBotExecutionDeps {
                routine_models: Arc::clone(&runtime.routine_models),
                authority: Arc::clone(&runtime.authority),
                app_service: runtime.app_service.clone(),
                providers: runtime.providers.clone(),
                pi_runtime: Arc::clone(&runtime.pi_runtime),
                peers,
                routine_host: Arc::new(|| None),
            }));
            port.dismissed(bot.id.clone(), claim.clone()).await.expect("dismiss");
            assert!(!card_shown(), "a dismissed run keeps no card");
            // A refused request no setting fixes is a notice under the Bot's name, not a card.
            let refused = serde_json::json!({
                "content": [], "api": "a", "provider": "p", "model": "m", "stopReason": "error", "timestamp": 1.0,
                "usage": aiden_pi_ai::types::Usage::default(), "errorMessage": "429: Too many requests",
            });
            let refused = serde_json::from_value(refused).expect("assistant message");
            runtime.services.set_window_focused(false);
            runtime.services.clear_recorded_banners();
            runtime.services.execution_issues.provider_error(&bot.id, &claim, &refused).await.expect("report");
            let banners = runtime.services.recorded_banners();
            assert_eq!(banners[0].title, format!("{}: Provider rate limit reached", bot.name));
            assert_eq!((banners[0].body.as_str(), banners[0].kind.as_str()), ("429: Too many requests", "issue"));

            // 5. A stalled run that was already over when the watchdog got to it leaves no stall mark.
            let stalled_at =
                runtime.tool_ctx.clock.now_ms() - aiden_bot_runtime::bot_run_watchdog::BOT_RUN_STALL_MS - 60_000;
            let mut stalled = crate::bots::tools::ActiveBotRun::default();
            (stalled.last_progress_at, stalled.quiet) = (stalled_at, Some(true));
            stalled.submission_id = "7".to_owned();
            locked(&runtime.services.active_runs).insert(bot.id.clone(), stalled);
            runtime.services.run_watchdog.check().await;
            assert!(!runtime.services.run_stalls.consume(&bot.id, "7").await, "nothing was stopped for stalling");
            runtime.services.run_ended(&bot.id);

            // 6. Routine preflight reads real routines from schedule_store and records health report on timer fire.
            runtime.services.start_background_timers(rt.handle());
            let now_ms = runtime.tool_ctx.clock.now_ms();
            let saved = runtime
                .schedule_store
                .save(
                    aiden_bots::scheduled_routines::ScheduledTaskSaveInput {
                        id: None,
                        name: "Morning check".to_owned(),
                        mode: "llm".to_owned(),
                        cron: "0 9 * * *".to_owned(),
                        timezone: Some(aiden_schedule::tz::system_timezone()),
                        prompt: Some("Check status.".to_owned()),
                        permission: None,
                        bot_id: Some(bot.id.clone()),
                        routine_schedule: Some(aiden_schedule::types::BotRoutineSchedule::Daily {
                            time: "09:00".to_owned(),
                        }),
                        source_proposal_id: None,
                        wake_up: None,
                        enabled: Some(true),
                        ..Default::default()
                    },
                    None,
                )
                .expect("save routine");
            runtime
                .schedule_store
                .update_runtime(&saved.id, Some(Some(now_ms + 5 * 60_000)), None, None, None)
                .expect("set next_run_at");
            runtime.rearm_routine_preflight().expect("rearm preflight");
            // The timer runs the check on another task: wait for its report, not for a fixed time.
            tokio::time::timeout(Duration::from_secs(10), async {
                while runtime.services.health_reports.get(&bot.id).is_none() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("routine preflight must run health check and store report");
            runtime.shutdown();
        });
    }

    #[test]
    fn startup_skips_bot_with_pending_delete_and_finishes_cleanup() {
        let (tmp, app, bot) = test_app_with_bot();
        let profile_dir = app.paths.user_data.clone();
        let config_dir = app.paths.config_dir.clone();
        let home = app.paths.home.clone();
        let bot_id = bot.id.clone();

        // Simulate a crash mid-delete by recording the Bot in pending-deletes.json before relaunch.
        let pending_file = profile_dir.join("bots").join("pending-deletes.json");
        std::fs::create_dir_all(pending_file.parent().expect("bots dir")).expect("mkdir");
        std::fs::write(&pending_file, serde_json::json!({ "version": 1, "botIds": [bot_id] }).to_string())
            .expect("write pending-deletes");
        app.services.bots.shutdown();
        drop(app);

        // Fresh launch must skip opening the pending-delete Bot and finish removing it on initialize().
        let paths = AppPaths { user_data: profile_dir, config_dir, home };
        let env = LaunchEnv {
            platform: Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(100, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        let relaunched = App::new(paths, env);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            let open_err = match relaunched.services.bots.runtime.sessions.conversation(&bot_id).await {
                Ok(_) => panic!("pending-delete Bot must be skipped at startup"),
                Err(error) => error,
            };
            assert!(
                open_err.contains("deleted") || open_err.contains("deleting") || open_err.contains("no longer exists"),
                "unexpected error for pending-delete Bot: {open_err}"
            );
            relaunched.services.bots.runtime.app_service.initialize().expect("app init");
            let _ = relaunched.services.bots.runtime.sessions.initialize().await.expect("sessions init");
            assert!(
                relaunched.services.bots.runtime.bot_store.get(&bot_id).expect("get").is_none(),
                "initialize() must finish removing the pending-delete Bot"
            );
        });
        relaunched.services.bots.shutdown();
        drop(tmp);
    }

    #[test]
    fn desktop_services_hooks_share_mcp_peer_host_banner_sink_and_focus() {
        let (_tmp, app, bot) = test_app_with_bot();
        let runtime = Arc::clone(&app.services.bots.runtime);
        let services = Arc::clone(&runtime.services);

        // Shared McpManager wired during App::new.
        assert!(
            Arc::ptr_eq(&services.mcp_manager(), &app.services.mcp),
            "DesktopBotServices must share App's McpManager"
        );

        // Real DesktopBotPeerHost is attached and answers discover() via BotPeerService::catalog.
        let peer_host = services.peer_host().expect("peer host must be attached");
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        let catalog = rt.block_on(peer_host.discover(&bot.id)).expect("peer catalog discover");
        assert!(catalog.is_object(), "peer catalog must return serialized BotPeerCatalog: {catalog}");

        // Window focus hook propagates into DesktopBotServices.
        assert!(!services.window_focused());
        services.set_window_focused(true);
        assert!(services.window_focused());
        services.set_window_focused(false);

        // Only a run that was going on can end.
        let running = BotSessionState::Running { submission_id: "submission-1".to_owned() };
        assert!(!services.run_state_changed(&bot.id, &running, &runtime.sessions, None));
        services.note_bot_run_progress(&bot.id);
        assert!(services.run_ended(&bot.id));
        assert!(!services.run_ended(&bot.id));
    }

    struct ManualTestClock {
        now: std::sync::atomic::AtomicI64,
    }

    impl ManualTestClock {
        fn new(start_ms: i64) -> Self {
            Self { now: std::sync::atomic::AtomicI64::new(start_ms) }
        }

        fn advance(&self, delta_ms: i64) -> i64 {
            self.now.fetch_add(delta_ms, Ordering::SeqCst) + delta_ms
        }
    }

    impl Clock for ManualTestClock {
        fn now_ms(&self) -> i64 {
            self.now.load(Ordering::SeqCst)
        }

        fn monotonic(&self) -> Duration {
            Duration::from_millis(self.now.load(Ordering::SeqCst).max(0) as u64)
        }
    }

    fn launch_test_app(paths: AppPaths, clock: Arc<dyn Clock>, id_seed: u32) -> App {
        let env = LaunchEnv {
            platform: Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock,
            ids: Arc::new(aiden_core::SequentialIds::new(id_seed, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        App::new(paths, env)
    }

    #[test]
    fn resume_requests_survive_restart_and_can_be_inspected_and_resumed() {
        use aiden_bot_runtime::bot_resume_operations::BotResumeOperationOptions;
        use aiden_feature_bots_pages::chat_pane::{BotLiveSnapshot, BotResumeStatus, BotResumeStep};
        use aiden_feature_bots_pages::chat_pause::BotSessionState as PaneSessionState;

        let (tmp, mut app, bot) = test_app_with_bot();
        let profile_dir = app.paths.user_data.clone();
        let config_dir = app.paths.config_dir.clone();
        let home = app.paths.home.clone();
        let bot_id = bot.id.clone();

        // 1. Open the Bot chat so the file-backed resume journal attaches, start a Resume request
        //    against an interrupted turn, and persist the attempt before a restart happens.
        app.open_bot_route(&bot_id);
        let mut interrupted = BotLiveSnapshot::empty(&bot_id);
        interrupted.state = PaneSessionState::Interrupted { submission_id: "1".to_owned(), blocked: None };
        app.bots_ui.chat_pane.on_snapshot(interrupted.clone());

        let step = app.bots_ui.chat_pane.resume_clicked().expect("resume_clicked");
        let (submission_id, token, preflight_id) = match step {
            BotResumeStep::ResumeStatus { submission_id, token, request_id } => (submission_id, token, request_id),
            other => panic!("expected ResumeStatus preflight step, got {other:?}"),
        };
        assert_eq!(submission_id, "1");

        let resumed_step = app
            .bots_ui
            .chat_pane
            .on_resume_status(
                &submission_id,
                token,
                &preflight_id,
                Ok(BotResumeStatus {
                    requires_unknown_cost_acknowledgement: false,
                    interrupted_submission_id: Some("1".to_owned()),
                    cost_receipt_id: None,
                }),
            )
            .expect("on_resume_status");
        let attempt = match resumed_step {
            BotResumeStep::Resume(attempt) => attempt,
            other => panic!("expected persisted Resume attempt, got {other:?}"),
        };
        let saved_request_id = attempt.request_id.clone();
        assert_eq!(attempt.submission_id, "1");
        assert_eq!(attempt.attempts, 1);
        assert!(
            app.bots_ui.resume_journal_path.exists(),
            "resume journal file must be persisted at {}",
            app.bots_ui.resume_journal_path.display()
        );

        // Also record a durable Resume operation receipt in the Bot's session database.
        let op_id = "resume-op-survives-restart";
        let op_opts = BotResumeOperationOptions {
            acknowledge_unknown_cost: false,
            expected_submission_id: Some("1".to_owned()),
            expected_cost_receipt_id: None,
        };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            let first = app
                .services
                .bots
                .runtime
                .sessions
                .resume_with_options(&bot_id, Some(op_id), Some(&op_opts))
                .await
                .expect("initial durable resume operation");
            assert!(!first.replayed);
        });

        // Simulate restart: shut down and drop App #1 completely.
        app.services.bots.shutdown();
        drop(app);

        // 2. Relaunch App #2 on the same profile directory and verify the persisted resume request
        //    hydrates automatically, can be inspected/retried with its original id, and clears once settled.
        let paths = AppPaths { user_data: profile_dir.clone(), config_dir: config_dir.clone(), home: home.clone() };
        let mut relaunched = launch_test_app(paths, Arc::new(aiden_core::SystemClock::new()), 200);
        relaunched.services.bots.runtime.app_service.initialize().expect("relaunch app_service init");
        relaunched.open_bot_route(&bot_id);

        assert!(relaunched.bots_ui.chat_pane.resume_journal_error.is_none(), "valid journal must hydrate cleanly");
        assert_eq!(relaunched.bots_ui.chat_pane.saved_resumes.len(), 1);
        assert_eq!(relaunched.bots_ui.chat_pane.saved_resumes[0].request_id, saved_request_id);
        assert_eq!(relaunched.bots_ui.chat_pane.saved_resumes[0].submission_id, "1");

        // Clicking Resume (or retrying) after restart reuses the persisted request_id instead of minting a new one.
        relaunched.bots_ui.chat_pane.on_snapshot(interrupted);
        let retry_step = relaunched.bots_ui.chat_pane.resume_clicked().expect("resume after restart");
        let retried = match retry_step {
            BotResumeStep::Resume(attempt) => attempt,
            other => panic!("expected saved Resume attempt on retry, got {other:?}"),
        };
        assert_eq!(retried.request_id, saved_request_id);
        assert_eq!(retried.attempts, 2);

        // Settling the retried resume removes it from the persisted journal.
        relaunched.bots_ui.chat_pane.on_resume_result(&saved_request_id, Ok(PaneSessionState::Idle), false);
        assert!(relaunched.bots_ui.chat_pane.saved_resumes.is_empty());

        // Verify durable session-level resume status inspection and idempotent replay across restart.
        rt.block_on(async {
            let status = relaunched
                .services
                .bots
                .runtime
                .sessions
                .execution_resume_status(&bot_id)
                .await
                .expect("execution_resume_status after restart");
            assert!(!status.requires_unknown_cost_acknowledgement);

            let replayed = relaunched
                .services
                .bots
                .runtime
                .sessions
                .resume_with_options(&bot_id, Some(op_id), Some(&op_opts))
                .await
                .expect("replayed resume operation after restart");
            assert!(replayed.replayed, "persisted resume operation id must replay across restart");
            assert!(!replayed.resumed);

            let conflicting_opts = BotResumeOperationOptions {
                acknowledge_unknown_cost: true,
                expected_submission_id: Some("1".to_owned()),
                expected_cost_receipt_id: None,
            };
            let conflict = relaunched
                .services
                .bots
                .runtime
                .sessions
                .resume_with_options(&bot_id, Some(op_id), Some(&conflicting_opts))
                .await;
            assert!(conflict.is_err(), "reusing a persisted resume id with different options must be refused");
        });

        // 3. Corrupted resume journal fails closed and is never silently overwritten on restart.
        let journal_path = relaunched.bots_ui.resume_journal_path.clone();
        relaunched.services.bots.shutdown();
        drop(relaunched);

        std::fs::write(&journal_path, "{ not valid json").expect("write corrupt journal");
        let paths = AppPaths { user_data: profile_dir, config_dir, home };
        let mut corrupt_relaunch = launch_test_app(paths, Arc::new(aiden_core::SystemClock::new()), 300);
        corrupt_relaunch.services.bots.runtime.app_service.initialize().expect("corrupt relaunch init");
        corrupt_relaunch.open_bot_route(&bot_id);
        assert!(
            corrupt_relaunch.bots_ui.chat_pane.resume_journal_error.is_some(),
            "unreadable resume journal must surface review error"
        );
        assert_eq!(std::fs::read_to_string(&journal_path).expect("read corrupt"), "{ not valid json");
        corrupt_relaunch.services.bots.shutdown();
        drop(tmp);
    }

    #[test]
    fn unopened_bot_updates_summary_and_persists_seen_state_across_restart() {
        use aiden_bot_runtime::durable_harness::ASSISTANT_ENTRY_KIND;
        use aiden_feature_bots::sidebar_preferences::is_bot_unread;
        use aiden_rune_test::Harness;

        let tmp = tempfile::tempdir().expect("tempdir");
        let profile_dir = tmp.path().join("user-data");
        let config_dir = tmp.path().join("config");
        let home = tmp.path().to_path_buf();
        let clock = Arc::new(ManualTestClock::new(1_767_225_600_000));

        let make_app = |clock: Arc<ManualTestClock>, seed: u32| {
            let paths = AppPaths { user_data: profile_dir.clone(), config_dir: config_dir.clone(), home: home.clone() };
            launch_test_app(paths, clock as Arc<dyn Clock>, seed)
        };

        let mut app = make_app(Arc::clone(&clock), 1);
        crate::providers::save_provider(
            &app.services.stores,
            &aiden_provider_prefs::types::Provider {
                id: "custom:box".to_owned(),
                kind: "openai".to_owned(),
                label: "Box".to_owned(),
                base_url: "http://127.0.0.1:8080/v1".to_owned(),
                models: vec!["local-model".to_owned()],
                default_model: Some("local-model".to_owned()),
                deployment: Some("local".to_owned()),
                ..Default::default()
            },
        )
        .expect("save provider");
        app.reload_providers();
        app.services.bots.runtime.app_service.initialize().expect("initialize");
        app.services.bots.acknowledge_notice("continue_full", false).expect("notice");
        let catalog = app.services.bots.runtime.capability_catalog_snapshot().expect("catalog");
        let (provider_id, model_id) = catalog
            .catalog
            .providers
            .iter()
            .find_map(|p| p.models.first().map(|m| (p.id.clone(), m.id.clone())))
            .expect("provider in catalog");

        let create_named_bot = |runtime: &DesktopBotRuntime, name: &str| {
            runtime
                .app_service
                .create_bot(CreateBotApplicationInput {
                    audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                    bot_id: None,
                    bot: BotCreateInput::new(name, "Summarize work."),
                    access: Some(AppBotAccessUpdate {
                        access_mode: "full".to_owned(),
                        catalog_revision: catalog.catalog.revision.clone(),
                        confirmed_foreground: Some(true),
                        provider_id: Some(provider_id.clone()),
                        model_id: Some(model_id.clone()),
                        vision_model: None,
                        web_search_enabled: None,
                        custom: None,
                    }),
                    grant_full_web_search: false,
                    preset_id: None,
                    source: None,
                })
                .expect("create bot")
        };

        let bot_open = create_named_bot(&app.services.bots.runtime, "Open Bot");
        let bot_bg = create_named_bot(&app.services.bots.runtime, "Background Bot");
        app.services.bots.run_on_test_runtime();

        // Start seen record BEFORE the background reply arrives so replies after this timestamp count as unread.
        app.bots_ui.start_seen_record();
        let reply_at_1 = clock.advance(2_000);

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        let append_reply = |runtime: &DesktopBotRuntime, bot_id: &str, text: &str, at: i64| {
            rt.block_on(async {
                let conv = runtime.sessions.conversation(bot_id).await.expect("open conversation");
                conv.append_entry(
                    ASSISTANT_ENTRY_KIND,
                    None,
                    vec![serde_json::json!({
                        "role": "assistant",
                        "content": [{ "type": "text", "text": text }],
                        "stopReason": "stop",
                        "timestamp": at,
                    })],
                )
                .expect("append assistant reply");
            });
        };

        // Append a reply to `bot_bg` while `bot_open` is the only open Bot.
        append_reply(&app.services.bots.runtime, &bot_bg.id, "Background report ready.", reply_at_1);
        app.open_bot_route(&bot_open.id);
        app.sync();

        let poll_until = |h: &mut Harness<App>, label: &str, pred: &dyn Fn(&App) -> bool| {
            for _ in 0..300 {
                h.update(|s, tx| {
                    crate::bots::bubble_feed::sync(s, Some(tx));
                    crate::bots::live::poll(s, tx);
                });
                if pred(h.state()) {
                    return;
                }
                std::thread::park_timeout(Duration::from_millis(10));
            }
            panic!("{label} timed out");
        };

        let mut h = Harness::mount(app, |_, _| rune::el(), (1280.0, 800.0), false);
        poll_until(&mut h, "unopened bot summary", &|s| {
            s.bots_ui
                .inbox_summaries
                .get(&bot_bg.id)
                .is_some_and(|summary| summary.preview.contains("Background report ready."))
        });

        // Unopened Bot updated its summary and shows as unread.
        let bg_summary = h.state().bots_ui.inbox_summaries.get(&bot_bg.id).expect("bg summary");
        assert_eq!(bg_summary.last_reply_at, Some(reply_at_1 as f64));
        assert!(
            is_bot_unread(&h.state().bots_ui.sidebar.prefs_snapshot, &bot_bg.id, Some(reply_at_1)),
            "unopened Bot with a newer reply must be unread"
        );

        // Opening the background Bot and polling marks its reply seen and persists it to disk.
        h.update(|s, tx| {
            s.open_bot_route(&bot_bg.id);
            s.bots_ui.mark_bot_reply_seen(&bot_bg.id);
            crate::bots::live::poll(s, tx);
        });
        assert_eq!(h.state().bots_ui.seen_up_to(&bot_bg.id), Some(reply_at_1));
        assert!(
            !is_bot_unread(&h.state().bots_ui.sidebar.prefs_snapshot, &bot_bg.id, Some(reply_at_1)),
            "seen reply must no longer be unread"
        );

        // Restart the app completely on the same profile directory; leave `bot_bg` unopened.
        h.update(|s, _| s.services.bots.shutdown());
        drop(h);

        let mut relaunched = make_app(Arc::clone(&clock), 100);
        relaunched.services.bots.runtime.app_service.initialize().expect("relaunch init");
        relaunched.services.bots.run_on_test_runtime();
        relaunched.open_bot_route(&bot_open.id);
        relaunched.sync();

        let mut h2 = Harness::mount(relaunched, |_, _| rune::el(), (1280.0, 800.0), false);
        poll_until(&mut h2, "relaunch unopened bot summary", &|s| {
            s.bots_ui.inbox_summaries.get(&bot_bg.id).and_then(|summary| summary.last_reply_at)
                == Some(reply_at_1 as f64)
        });

        // The reply seen before restart must NOT come back as unread after restart.
        assert_eq!(h2.state().bots_ui.seen_up_to(&bot_bg.id), Some(reply_at_1));
        assert!(
            !is_bot_unread(&h2.state().bots_ui.sidebar.prefs_snapshot, &bot_bg.id, Some(reply_at_1)),
            "already-seen reply must stay read across restart"
        );

        // A NEW reply arriving for the still-unopened Bot updates its summary and turns it unread again.
        let reply_at_2 = clock.advance(15_000);
        append_reply(&h2.state().services.bots.runtime, &bot_bg.id, "Second background update.", reply_at_2);
        h2.update(|s, _| {
            s.sync();
        });
        poll_until(&mut h2, "second unopened bot summary", &|s| {
            s.bots_ui
                .inbox_summaries
                .get(&bot_bg.id)
                .is_some_and(|summary| summary.preview.contains("Second background update."))
        });
        let bg_summary_2 = h2.state().bots_ui.inbox_summaries.get(&bot_bg.id).expect("second bg summary");
        assert_eq!(bg_summary_2.last_reply_at, Some(reply_at_2 as f64));
        assert!(
            is_bot_unread(&h2.state().bots_ui.sidebar.prefs_snapshot, &bot_bg.id, Some(reply_at_2)),
            "new reply on unopened Bot must become unread again"
        );

        h2.update(|s, _| s.services.bots.shutdown());
        drop(h2);
        drop(tmp);
    }
}
