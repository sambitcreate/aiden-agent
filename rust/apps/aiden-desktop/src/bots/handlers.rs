//! Desktop Bot IPC handler bundle (`aiden-bot-handlers` + `BotComputerHandlers`).
//!
//! Mounts `BotHandlers` via `BotHandlersBuilder` with the shared `AsyncBotMutationGate`,
//! `BotPhotoHandlerDeps`, `BotBubbleHandlers`, `BotApprovals`, `BotHandoffs`, `BotPlans`,
//! `BotQuestions`, `BotRuleStore`, `BotFiles`, `BotMemory`, `BotOpenWork`, `BotConnectorWatches`,
//! `BotAccessRequests`, `BotBrowser`, `BotHealth`, `BotIssues`, `BotPeers`, `BotPendingChanges`,
//! `BotEventRoutines`, and `BotComputerHandlers`, and starts via
//! `start_bot_application_then_reconcile`.
//! On unsupported platforms (`!capabilities.bots`), `BotHandlers::invoke` refuses all Bot channels.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use aiden_bot_computers::handlers::{BotComputerHandlers, BotExistsLookup, StatusBroadcaster};
use aiden_bot_computers::types::{
    BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerStartReason, BotComputerStatus,
};
use aiden_bot_handlers::BotHandlers;
use aiden_bot_handlers::bot_access_requests::{BotAccessRequestAnswerResponse, BotAccessRequestHandlerPort};
use aiden_bot_handlers::bot_browser::BotBrowserHandlerPort;
use aiden_bot_handlers::bot_connector_watches::BotConnectorWatchServicePort;
use aiden_bot_handlers::bot_files::BotFileHandlerPort;
use aiden_bot_handlers::bot_handoffs::{BotHandoffOpenPort, BotHandoffOpened};
use aiden_bot_handlers::bot_health::BotHealthHandlerPort;
use aiden_bot_handlers::bot_issues::BotIssueHandlerPort;
use aiden_bot_handlers::bot_lazy_groups::{
    BotPlatformCapabilities, BotStartupOutcome, collect_bot_surface_channels, start_bot_application_then_reconcile,
};
use aiden_bot_handlers::bot_memory::BotExistsPort;
use aiden_bot_handlers::bot_open_work::BotOpenWorkOwnerPort;
use aiden_bot_handlers::bot_peers::BotPeerOwnerPort;
use aiden_bot_handlers::bot_pending_changes::BotPendingChangeCleanupPort;
use aiden_bot_handlers::bot_photo::{BotPhotoBotLookup, BotPhotoHandlerDeps};
use aiden_bot_handlers::bot_routine_models::{BotRoutineModelInvocation, BotRoutineModelSettingsPort};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult, RendererDocumentOwner, from_serde_value, to_serde_value};
use aiden_bot_routine_events::connector_types::BotConnectorWatchError;
use aiden_bot_runtime::bot_access_requests::{
    BotAccessAnswerOutcome, BotAccessAuthorizationReceipt, BotAccessAuthorize, BotAccessRequestPrompt,
};
use aiden_bot_runtime::bot_approvals::AssertCurrent;
use aiden_bot_runtime::bot_computer_handoff::{
    BotComputerHandoffDeps, BotComputerHandoffHost, BotComputerHandoffOpener, create_bot_computer_handoff_opener,
};
use aiden_bot_runtime::bot_handoff_open::{BotHandoffOpenFrom, BotHandoffOpeners, open_bot_handoff};
use aiden_bot_runtime::bot_run_access::{BotRunAccessGrant, RunAccessIdentity, RunAccessOwner};
use aiden_bot_runtime::contracts::{BOT_RUN_ACCESS_MAX_AGE_MS, BotAccessAuthorization, BotAccessChoice};
use aiden_bot_runtime::error::{BotError, BotResult};
use aiden_bots::application_service::BotApplicationError;
use aiden_bots::avatar_store::BotAvatarApplicationAdapter;
use aiden_bots::bot_store::BotStore;
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::file_tool_router::BotFileToolAccess;
use aiden_bots::folder_grant_journal::{BotFolderGrantInput, FolderIdentity};
use aiden_bots::health::{BotHealthReport, BotHealthTrigger};
use aiden_bots::issues::service::BotIssueService;
use aiden_bots::issues::store::{BotIssue as StoredBotIssue, BotIssueAction as StoredBotIssueAction};
use aiden_bots::learning::BotLearningUndoOutcome;
use aiden_bots::managed_workspace::BotManagedWorkspaceCore;
use aiden_bots::memory::service::{BotMemoryRuntime, BotMemoryService};
use aiden_bots::memory::types::{
    BotMemoryChangedEvent, BotMemoryEditInput, BotMemoryEditResult, BotMemoryError, BotMemoryView,
};
use aiden_bots::routine_models::{
    BotRoutineModelCatalog, BotRoutineModelLifetime, BotRoutineModelResult, BotRoutineModelRun, BotRoutineModelSave,
    BotRoutineModelSettings,
};
use aiden_bots::routine_proposals::parse_bot_routine_proposal_respond;
use aiden_bots::scheduled_routines::{
    BotRoutineCreateInput, BotRoutineDeleteInput, BotRoutineRunNowInput, BotRoutineUpdateInput,
};
use aiden_bots::types::BotDefinition;
use aiden_core::{Clock as _, Platform};
use aiden_json::{Value, json};
use aiden_schedule::types::BotRoutineSchedule;
use aiden_shared::bots::access_requests::BotAccessChoice as SharedAccessChoice;
use aiden_shared::bots::issues::{BotIssue as SharedBotIssue, BotIssueAction as SharedBotIssueAction, bot_issue_of};
use async_trait::async_trait;

use super::bubbles::DesktopBotBubbles;
use super::peers::DesktopBotPeersService;
use super::remote_lists::{resume_status_value, routine_model_directory};
use super::routine_events::{DesktopBotEventRoutinesHandlerPort, host_for_profile};
use super::runtime::{DESKTOP_AUDIENCE_ID, DesktopBotRuntime};
use crate::app::UiSender;

/// Resolve `BotPlatformCapabilities` for the desktop's OS & arch (`hostPlatformCapabilities`).
pub fn desktop_bot_platform_capabilities(platform: Platform) -> BotPlatformCapabilities {
    let os = match platform {
        Platform::MacOs => "darwin",
        Platform::Linux => "linux",
        Platform::Other => std::env::consts::OS,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    let caps = aiden_profile::host_platform_capabilities(os, arch);
    BotPlatformCapabilities { bots: caps.bots, bot_computers: caps.bot_computers }
}

struct DesktopBotLookup {
    store: Arc<BotStore>,
}

impl BotPhotoBotLookup for DesktopBotLookup {
    fn get(&self, bot_id: &str) -> IpcResult<Option<BotDefinition>> {
        self.store.get(bot_id).map_err(|e| e.to_string())
    }
}

#[async_trait]
impl BotExistsPort for DesktopBotLookup {
    async fn exists(&self, bot_id: &str) -> IpcResult<bool> {
        self.store.get(bot_id).map(|b| b.is_some()).map_err(|e| e.to_string())
    }
}

#[async_trait]
impl BotExistsLookup for DesktopBotLookup {
    async fn bot_exists(&self, bot_id: &str) -> bool {
        self.store.get(bot_id).ok().flatten().is_some()
    }
}

struct DesktopBotFilePort {
    opener: Arc<OnceLock<Arc<dyn aiden_core::Opener>>>,
    managed_workspace: Arc<BotManagedWorkspaceCore>,
}

#[async_trait]
impl BotFileHandlerPort for DesktopBotFilePort {
    async fn home_path(&self, bot_id: &str) -> IpcResult<PathBuf> {
        self.managed_workspace.resolve(bot_id).map(|res| PathBuf::from(res.home_path)).map_err(|e| e.to_string())
    }

    async fn reveal(&self, path: &std::path::Path) -> IpcResult<()> {
        let opener = self.opener.get().ok_or("Aiden is still starting. Try again.")?;
        opener.open(aiden_core::OpenRequest::Reveal(path.to_owned()))
    }
}

type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// The Bot's own computer, for a card that names it.
struct DesktopComputerHandoffHost(aiden_bot_computers::host::BotComputerHostService);

impl BotComputerHandoffHost for DesktopComputerHandoffHost {
    fn computer(&self, bot_id: &str) -> BoxFuture<'static, Option<BotComputerStatus>> {
        let (host, bot_id) = (self.0.clone(), bot_id.to_owned());
        Box::pin(async move { host.computer(&bot_id).await })
    }

    fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
    ) -> BoxFuture<'static, Result<BotComputerConnection, BotComputerError>> {
        let (host, bot_id) = (self.0.clone(), bot_id.to_owned());
        Box::pin(async move { host.ensure_running(&bot_id, reason, None).await })
    }

    fn run_guest_command(
        &self,
        bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
    ) -> BoxFuture<'static, Result<BotComputerGuestCommandResult, BotComputerError>> {
        let (host, bot_id, command) = (self.0.clone(), bot_id.to_owned(), command.to_owned());
        Box::pin(async move { host.run_guest_command(&bot_id, &command, timeout_ms, max_output_bytes, None).await })
    }
}

/// Opens a waiting card where it belongs (`bot-handoff-open-main.ts`).
struct DesktopBotHandoffOpenPort {
    runtime: Arc<DesktopBotRuntime>,
    opener: Arc<OnceLock<Arc<dyn aiden_core::Opener>>>,
    /// Kept between cards: it remembers whose screen it took over, to give it back.
    computer: OnceLock<BotComputerHandoffOpener>,
}

impl DesktopBotHandoffOpenPort {
    fn new(runtime: Arc<DesktopBotRuntime>, opener: Arc<OnceLock<Arc<dyn aiden_core::Opener>>>) -> Self {
        Self { runtime, opener, computer: OnceLock::new() }
    }

    fn computer_opener(&self) -> Option<BotComputerHandoffOpener> {
        let computers = &self.runtime.bot_computers;
        if !computers.supported() {
            return None;
        }
        let opener = self.computer.get_or_init(|| {
            create_bot_computer_handoff_opener(BotComputerHandoffDeps {
                host: Arc::new(DesktopComputerHandoffHost(computers.host())),
                control: computers.tool_services().control,
                handoffs: (*self.runtime.handoffs).clone(),
                enabled: true,
                on_error: Some(Arc::new(|error| {
                    eprintln!("[bots] A sign-in couldn't open on the Bot's computer: {error}");
                })),
            })
        });
        Some(Arc::clone(opener))
    }
}

#[async_trait]
impl BotHandoffOpenPort for DesktopBotHandoffOpenPort {
    async fn open(
        &self,
        bot_id: &str,
        handoff_id: &str,
        _owner: &RendererDocumentOwner,
    ) -> IpcResult<BotHandoffOpened> {
        let Some(prompt) = self.runtime.handoffs.get(bot_id, handoff_id) else {
            return Ok(BotHandoffOpened::None);
        };
        let links = Arc::clone(&self.opener);
        let runtime = Arc::clone(&self.runtime);
        let mut openers = BotHandoffOpeners::new(
            move |url: &str| {
                let opened =
                    links.get().ok_or_else(|| "Aiden is still starting. Try again.".to_owned()).and_then(|opener| {
                        opener.open(aiden_core::OpenRequest::Url(aiden_browser::core_helpers::external_url(url)?))
                    });
                Box::pin(async move { opened.map_err(BotError::new) })
            },
            move |bot_id: &str| {
                runtime.services.ask_for_chat(bot_id);
                Box::pin(async { Ok(()) })
            },
        );
        let opener = Arc::clone(&self.runtime.services.browser_handoff_opener);
        openers.bot_browser = Some(Arc::new(move |b_id: &str, w_id: &str, url: Option<&str>, hold: &str| {
            let opener = Arc::clone(&opener);
            let b_id = b_id.to_owned();
            let w_id = w_id.to_owned();
            let url = url.map(str::to_owned);
            let hold = hold.to_owned();
            Box::pin(async move { opener(b_id, w_id, url, hold, None).await })
        }));
        if let Some(computer) = self.computer_opener() {
            openers.bot_computer = Some(Arc::new(move |b_id: &str, w_id: &str, url: Option<&str>| {
                computer(b_id.to_owned(), w_id.to_owned(), url.map(str::to_owned))
            }));
        }
        openers.on_opener_error =
            Some(Arc::new(|error| eprintln!("[bots] A card's page couldn't open on the Bot's own screen: {error}")));
        open_bot_handoff(&prompt, BotHandoffOpenFrom::Desktop, &openers).await.map_err(|e| e.message().to_owned())
    }
}

struct DesktopBotRoutineModelPort {
    runtime: Arc<DesktopBotRuntime>,
}

#[async_trait]
impl BotRoutineModelSettingsPort for DesktopBotRoutineModelPort {
    async fn list_routines(&self, bot_id: &str) -> IpcResult<Value> {
        routine_model_directory(&self.runtime, bot_id).await
    }

    async fn resume_status(&self, bot_id: &str) -> IpcResult<Value> {
        let status = self.runtime.execution.execution_resume_status(bot_id).await.map_err(|e| e.message)?;
        Ok(resume_status_value(&status))
    }

    async fn read(&self, bot_id: &str, routine_id: &str) -> IpcResult<BotRoutineModelSettings> {
        self.runtime.routine_models.read(bot_id, routine_id)
    }

    async fn catalog(&self, bot_id: &str, routine_id: &str) -> IpcResult<BotRoutineModelCatalog> {
        self.runtime.routine_models.catalog(bot_id, routine_id)
    }

    async fn read_runs(&self, bot_id: &str, routine_id: &str) -> IpcResult<Vec<BotRoutineModelRun>> {
        self.runtime.routine_models.read_runs(bot_id, routine_id)
    }

    async fn save(
        &self,
        input: BotRoutineModelSave,
        lifetime: BotRoutineModelInvocation,
    ) -> IpcResult<BotRoutineModelResult> {
        lifetime.assert_current()?;
        let caller = BotRoutineModelLifetime {
            signal: BotAbortSignal::new(),
            assert_current: Arc::new(move || {
                lifetime.signal.throw_if_aborted()?;
                lifetime.assert_current()
            }),
        };
        Ok(self.runtime.routine_models.save(&input, &caller))
    }
}

struct DesktopStatusBroadcaster {
    ui: UiSender,
}

impl StatusBroadcaster for DesktopStatusBroadcaster {
    fn broadcast(&self, _channel: &str, _payload: serde_json::Value) {
        self.ui.wake();
    }
}

// ── Bot access requests ───────────────────────────────────────────────────────────────────────

struct DesktopAccessRequestPort {
    runtime: Arc<DesktopBotRuntime>,
}

fn access_answer_invalid() -> BotError {
    BotError::new("That answer doesn’t match the card.")
}

fn access_answer_stale() -> BotError {
    BotError::stale("This access request is no longer active. Ask again.")
}

fn access_owner_current(owner: &aiden_bot_runtime::bot_access_requests::BotAccessOwner, now: i64) -> BotResult<()> {
    if owner.signal.aborted() || owner.deadline < 0 || now >= owner.deadline {
        return Err(access_answer_stale());
    }
    Ok(())
}

impl DesktopAccessRequestPort {
    async fn validate_owner(
        clock: &dyn aiden_core::Clock,
        owner: &Option<aiden_bot_runtime::bot_access_requests::BotAccessOwner>,
    ) -> BotResult<()> {
        let Some(owner) = owner.as_ref() else {
            return Err(access_answer_stale());
        };
        access_owner_current(owner, clock.now_ms())?;
        let validate: AssertCurrent = owner.validate.clone();
        validate().await?;
        access_owner_current(owner, clock.now_ms())
    }

    fn revalidate(runtime: &Arc<DesktopBotRuntime>, bot_id: &str, expected_revision: &str) -> BotResult<()> {
        let policy = runtime.capability_store.get_bot_policy(bot_id).map_err(|e| BotError::new(e.to_string()))?;
        if policy.revision != expected_revision {
            return Err(BotError::stale("This Bot's access changed. Ask for access again."));
        }
        let chat_id =
            super::execution_port::canonical_chat_id(&runtime.app_service, bot_id).map_err(BotError::stale)?;
        let admission =
            runtime.authority.admit(DESKTOP_AUDIENCE_ID, bot_id, &chat_id).map_err(|e| BotError::stale(e.message))?;
        let checked = admission.revalidate_before_effect();
        admission.release();
        checked.map_err(|e| BotError::stale(e.message))
    }

    fn record_once_grant(
        runtime: &DesktopBotRuntime,
        prompt: &BotAccessRequestPrompt,
        choice: BotAccessChoice,
        policy_revision: &str,
    ) -> BotResult<Option<BotAccessAuthorizationReceipt>> {
        let now = runtime.tool_ctx.clock.now_ms();
        let auth: &BotAccessAuthorization = &prompt.authorization;
        let grant = BotRunAccessGrant {
            request_ids: auth.request_ids.clone(),
            target: prompt.target,
            key: if prompt.target == aiden_bot_runtime::contracts::BotAccessTarget::WholeMac {
                "whole_mac".to_owned()
            } else {
                auth.root.clone()
            },
            root: auth.root.clone(),
            label: prompt.label.clone(),
            identity: auth
                .identity
                .as_ref()
                .map(|identity| RunAccessIdentity { device: identity.device.clone(), inode: identity.inode.clone() }),
            policy_revision: policy_revision.to_owned(),
            access: BotFileToolAccess::Write,
            owner: RunAccessOwner { kind: "access".to_owned(), id: prompt.wait_id.clone() },
            expires_at: now.saturating_add(BOT_RUN_ACCESS_MAX_AGE_MS),
            granted_at: now,
        };
        runtime.services.run_access.grant(&prompt.bot_id, grant).map_err(|e| BotError::new(e.message()))?;
        Ok(Some(BotAccessAuthorizationReceipt {
            saved_for_future: None,
            hint: None,
            effective_choice: Some(choice),
            tally: None,
        }))
    }
}

fn runtime_access_choice(choice: SharedAccessChoice) -> BotAccessChoice {
    match choice {
        SharedAccessChoice::Once => BotAccessChoice::Once,
        SharedAccessChoice::Always => BotAccessChoice::Always,
        SharedAccessChoice::NotNow => BotAccessChoice::NotNow,
    }
}

#[async_trait]
impl BotAccessRequestHandlerPort for DesktopAccessRequestPort {
    async fn answer(
        &self,
        bot_id: &str,
        wait_id: &str,
        choice: SharedAccessChoice,
    ) -> IpcResult<BotAccessRequestAnswerResponse> {
        let choice = runtime_access_choice(choice);
        let runtime = Arc::clone(&self.runtime);
        let requests = Arc::clone(&runtime.services.access_requests);
        let wait_for_grant = wait_id.to_owned();
        let expected_bot_id = bot_id.to_owned();
        let runtime_for_answer = Arc::clone(&runtime);
        let authorize: BotAccessAuthorize = Arc::new(move |prompt: BotAccessRequestPrompt, choice| {
            let runtime = Arc::clone(&runtime_for_answer);
            let wait_id = wait_for_grant.clone();
            let bot_id = expected_bot_id.clone();
            Box::pin(async move {
                if !prompt.choices.contains(&choice) {
                    return Err(access_answer_invalid());
                }
                let auth = prompt.authorization.clone();
                if auth.request_ids.is_empty()
                    || !auth.choices.contains(&choice)
                    || auth.target != prompt.target
                    || prompt.bot_id != bot_id
                {
                    return Err(access_answer_invalid());
                }
                if choice == BotAccessChoice::Always
                    && (auth.target != aiden_bot_runtime::contracts::BotAccessTarget::Folder
                        || prompt.target != aiden_bot_runtime::contracts::BotAccessTarget::Folder
                        || prompt.grant.is_none())
                {
                    return Err(access_answer_invalid());
                }
                Self::validate_owner(runtime.tool_ctx.clock.as_ref(), &prompt.owner).await?;
                Self::revalidate(&runtime, &prompt.bot_id, &auth.policy_revision)?;
                if choice == BotAccessChoice::NotNow {
                    return Ok(None);
                }
                if choice == BotAccessChoice::Once {
                    return Self::record_once_grant(&runtime, &prompt, choice, &auth.policy_revision);
                }
                // Always: persist the folder grant through the real Bot application service.
                let identity = auth.identity.clone().ok_or_else(access_answer_invalid)?;
                let owner = prompt.owner.clone().ok_or_else(access_answer_stale)?;
                let owner_for_grant = owner.clone();
                let clock_for_grant = Arc::clone(&runtime.tool_ctx.clock);
                let owner_assert = move || -> Result<(), BotApplicationError> {
                    access_owner_current(&owner_for_grant, clock_for_grant.now_ms())
                        .map_err(|e| BotApplicationError::AccessRequestStale(e.message().to_owned()))
                };
                let input = BotFolderGrantInput {
                    audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                    bot_id: prompt.bot_id.clone(),
                    folder_path: auth.root.clone(),
                    root_id: auth.root_id.clone(),
                    expected_revision: auth.policy_revision.clone(),
                    expected_inventory_revision: auth.inventory_revision.clone(),
                    expected_identity: FolderIdentity { device: identity.device, inode: identity.inode },
                    operation_id: wait_id.clone(),
                    approval_tally: None,
                };
                runtime
                    .app_service
                    .grant_bot_folder(input, Some(&owner_assert))
                    .map_err(|error| BotError::new(error.to_string()))?;
                Self::validate_owner(runtime.tool_ctx.clock.as_ref(), &Some(owner)).await?;
                let new_revision = runtime
                    .capability_store
                    .get_bot_policy(&prompt.bot_id)
                    .map_err(|e| BotError::new(e.to_string()))?
                    .revision;
                Self::revalidate(&runtime, &prompt.bot_id, &new_revision)?;
                let receipt = Self::record_once_grant(&runtime, &prompt, choice, &new_revision)?;
                Ok(receipt.map(|mut receipt| {
                    receipt.saved_for_future = Some(true);
                    receipt
                }))
            })
        });
        let outcome =
            requests.answer(bot_id, wait_id, choice, authorize, None).await.map_err(|e| e.message().to_owned())?;
        match outcome {
            BotAccessAnswerOutcome::Answered => {
                Ok(BotAccessRequestAnswerResponse { answered: true, saved_for_future: None })
            }
            BotAccessAnswerOutcome::SavedForFuture => {
                Ok(BotAccessRequestAnswerResponse { answered: true, saved_for_future: Some(true) })
            }
            BotAccessAnswerOutcome::NotWaiting => {
                Ok(BotAccessRequestAnswerResponse { answered: false, saved_for_future: None })
            }
            BotAccessAnswerOutcome::Invalid => Err("That answer doesn’t match the card.".to_owned()),
        }
    }
}

// ── Bot browser workspace ─────────────────────────────────────────────────────────────────────

struct DesktopBotBrowserPort {
    runtime: Arc<DesktopBotRuntime>,
}

#[async_trait]
impl BotBrowserHandlerPort for DesktopBotBrowserPort {
    async fn workspace(&self, bot_id: &str) -> IpcResult<Option<String>> {
        let Ok(resolved) = self.runtime.managed_workspace.resolve(bot_id) else {
            return Ok(None);
        };
        aiden_browser::bot_workspaces::register_bot_browser_workspace(&resolved.workspace_id, bot_id)?;
        Ok(Some(resolved.workspace_id))
    }
}

// ── Bot health ────────────────────────────────────────────────────────────────────────────────

struct DesktopBotHealthPort {
    runtime: Arc<DesktopBotRuntime>,
}

#[async_trait]
impl BotHealthHandlerPort for DesktopBotHealthPort {
    fn report(&self, bot_id: &str) -> Option<BotHealthReport> {
        self.runtime.services.health_reports.get(bot_id)
    }

    async fn check(&self, bot_id: &str) -> IpcResult<BotHealthReport> {
        Ok(self.runtime.check_bot_health(bot_id, BotHealthTrigger::Manual, None))
    }
}

// ── Bot issues ────────────────────────────────────────────────────────────────────────────────

fn shared_issue_action(action: &SharedBotIssueAction) -> StoredBotIssueAction {
    match action {
        SharedBotIssueAction::OpenSettings { section } => {
            StoredBotIssueAction::OpenSettings { section: section.as_str().to_owned() }
        }
        SharedBotIssueAction::ResumeRoutine { routine_id } => {
            StoredBotIssueAction::ResumeRoutine { routine_id: routine_id.clone() }
        }
        SharedBotIssueAction::StopRun => StoredBotIssueAction::StopRun,
        SharedBotIssueAction::KeepWaiting => StoredBotIssueAction::KeepWaiting,
        SharedBotIssueAction::OpenChat => StoredBotIssueAction::OpenChat,
        SharedBotIssueAction::AllowFolder => StoredBotIssueAction::AllowFolder,
        SharedBotIssueAction::DismissAccess => StoredBotIssueAction::DismissAccess,
    }
}

fn stored_issue_to_shared(issue: &StoredBotIssue, bot_id: &str) -> IpcResult<SharedBotIssue> {
    let value = aiden_json::to_value(issue).map_err(|e| e.to_string())?;
    bot_issue_of(&value, Some(bot_id)).ok_or_else(|| "This Bot issue could not be read.".to_owned())
}

struct DesktopBotIssuePort {
    service: BotIssueService,
}

#[async_trait]
impl BotIssueHandlerPort for DesktopBotIssuePort {
    async fn act(
        &self,
        bot_id: &str,
        issue_id: &str,
        action: SharedBotIssueAction,
    ) -> IpcResult<aiden_bots::issues::BotIssueActResult> {
        let action = shared_issue_action(&action);
        self.service.act(bot_id, issue_id, &action).map_err(|e| e.to_string())
    }

    async fn list(&self, bot_id: &str, open: Option<bool>) -> IpcResult<Vec<SharedBotIssue>> {
        let issues = self.service.list(bot_id, open.unwrap_or(false))?;
        issues.iter().map(|issue| stored_issue_to_shared(issue, bot_id)).collect()
    }
}

// ── Bot memory adapter over the runtime trait ─────────────────────────────────────────────────

struct DesktopMemoryService {
    inner: Arc<dyn BotMemoryRuntime>,
}

impl BotMemoryService for DesktopMemoryService {
    fn view(&self, bot_id: &str) -> Result<BotMemoryView, BotMemoryError> {
        self.inner.view(bot_id)
    }

    fn edit(&self, input: &BotMemoryEditInput) -> Result<BotMemoryEditResult, BotMemoryError> {
        self.inner.edit(input)
    }

    fn on_changed(&self, listener: Arc<dyn Fn(BotMemoryChangedEvent) + Send + Sync>) -> usize {
        self.inner.on_changed(listener)
    }

    fn off_changed(&self, listener_id: usize) {
        self.inner.off_changed(listener_id)
    }
}

// ── Extra Bot IPC channels (learning, lessons, skill proposals, scheduled routines) ──────────

pub(super) fn extract_bot_id(input: &Value) -> IpcResult<String> {
    if let Some(s) = input.as_str()
        && !s.trim().is_empty()
    {
        return Ok(s.trim().to_owned());
    }
    input
        .get("botId")
        .or_else(|| input.get("bot_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "Missing botId.".to_owned())
}

fn require_string_field(input: &Value, key: &str) -> IpcResult<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("Missing {key}."))
}

/// An object carrying only `allowed` keys, as the learning and proposal channels require.
fn strict_fields<'a>(value: &'a Value, allowed: &[&str], invalid: &str) -> IpcResult<&'a Value> {
    match value.as_object() {
        Some(record) if record.keys().all(|key| allowed.iter().any(|allowed| key == *allowed)) => Ok(value),
        _ => Err(invalid.to_owned()),
    }
}

/// A change, lesson or proposal id: 8 to 64 letters, digits and dashes.
fn learning_id(value: Option<&Value>, invalid: &str) -> IpcResult<String> {
    value
        .and_then(Value::as_str)
        .filter(|id| (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .map(str::to_owned)
        .ok_or_else(|| invalid.to_owned())
}

/// Runs blocking store work away from the async worker the handler runs on.
pub(super) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> IpcResult<T> + Send + 'static) -> IpcResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|error| error.to_string())?
}

const INVALID_LEARNING_REQUEST: &str = "Invalid learning request.";
const INVALID_LEARNING_ID: &str = "Invalid learning id.";

fn learning_undo_reply(outcome: BotLearningUndoOutcome) -> Value {
    match outcome {
        BotLearningUndoOutcome::Ok(_) => json!({ "ok": true }),
        BotLearningUndoOutcome::Err(code) => json!({ "ok": false, "code": code }),
    }
}

/// Registers a channel whose work is blocking store access.
fn register_blocking(
    reg: &mut BotHandlerRegistry,
    runtime: &Arc<DesktopBotRuntime>,
    channel: &'static str,
    work: fn(&DesktopBotRuntime, &Value) -> IpcResult<Value>,
) {
    let rt = Arc::clone(runtime);
    reg.register(
        channel,
        Arc::new(move |_owner, input| {
            let rt = Arc::clone(&rt);
            Box::pin(blocking(move || work(&rt, &input)))
        }),
    );
}

fn learning_get(rt: &DesktopBotRuntime, input: &Value) -> IpcResult<Value> {
    let input = strict_fields(input, &["botId"], INVALID_LEARNING_REQUEST)?;
    let bot_id = extract_bot_id(input)?;
    if rt.bot_store.get(&bot_id).map_err(|e| e.to_string())?.is_none() {
        return Err("This Bot no longer exists.".to_owned());
    }
    rt.services.learning.overview(&bot_id).map(|overview| from_serde_value(&overview))
}

fn learning_undo(rt: &DesktopBotRuntime, input: &Value) -> IpcResult<Value> {
    let input = strict_fields(input, &["botId", "changeId"], INVALID_LEARNING_REQUEST)?;
    let change_id = learning_id(input.get("changeId"), INVALID_LEARNING_ID)?;
    rt.services.learning_history.undo(&extract_bot_id(input)?, &change_id).map(learning_undo_reply)
}

fn learning_undo_in_chat(rt: &DesktopBotRuntime, input: &Value) -> IpcResult<Value> {
    let input = strict_fields(input, &["botId", "target"], INVALID_LEARNING_REQUEST)?;
    let bot_id = extract_bot_id(input)?;
    let target = input.get("target").ok_or_else(|| INVALID_LEARNING_REQUEST.to_owned())?;
    let target = strict_fields(target, &["kind", "lessonId", "changeId"], INVALID_LEARNING_REQUEST)?;
    match target.get("kind").and_then(Value::as_str) {
        Some("lesson") => {
            let lesson_id = learning_id(target.get("lessonId"), INVALID_LEARNING_ID)?;
            rt.services.learning.remove_lesson(&bot_id, &lesson_id)?;
            Ok(json!({ "ok": true }))
        }
        // The line's own change: never whichever tidy happens to be newest.
        Some("change") => {
            let change_id = learning_id(target.get("changeId"), INVALID_LEARNING_ID)?;
            rt.services.learning_history.undo(&bot_id, &change_id).map(learning_undo_reply)
        }
        _ => Err(INVALID_LEARNING_REQUEST.to_owned()),
    }
}

fn lessons_respond(rt: &DesktopBotRuntime, input: &Value) -> IpcResult<Value> {
    let input = strict_fields(input, &["botId", "lessonId", "decision"], INVALID_LEARNING_REQUEST)?;
    let keep = match input.get("decision").and_then(Value::as_str) {
        Some("keep") => true,
        Some("dismiss") => false,
        _ => return Err(INVALID_LEARNING_REQUEST.to_owned()),
    };
    let lesson_id = learning_id(input.get("lessonId"), INVALID_LEARNING_ID)?;
    let status = rt.services.learning.respond_lesson(&extract_bot_id(input)?, &lesson_id, keep)?;
    Ok(json!({ "status": status }))
}

fn lessons_remove(rt: &DesktopBotRuntime, input: &Value) -> IpcResult<Value> {
    let input = strict_fields(input, &["botId", "lessonId"], INVALID_LEARNING_REQUEST)?;
    let lesson_id = learning_id(input.get("lessonId"), INVALID_LEARNING_ID)?;
    rt.services.learning.remove_lesson(&extract_bot_id(input)?, &lesson_id)?;
    Ok(json!({ "ok": true }))
}

fn skill_proposals_respond(rt: &DesktopBotRuntime, input: &Value) -> IpcResult<Value> {
    let bot_id = extract_bot_id(input)?;
    let proposal_id = require_string_field(input, "proposalId")?;
    let decision = require_string_field(input, "decision")?;
    if !matches!(decision.as_str(), "add" | "dismiss") {
        return Err(format!("Unknown skill proposal decision: {decision}"));
    }
    let status = rt.services.skill_proposals.respond(&bot_id, &proposal_id, &decision)?;
    Ok(json!({ "ok": true, "status": status }))
}

/// Add routine / Not now on a card the Bot showed. A repeat returns the settled answer.
/// Accepting a link routine shows its link once, here only.
fn routine_proposals_respond(rt: &DesktopBotRuntime, input: &Value) -> IpcResult<Value> {
    let answer = rt.services.routine_proposals.respond(parse_bot_routine_proposal_respond(&to_serde_value(input))?)?;
    let mut reply = serde_json::json!({ "status": answer.status });
    if let Some(routine_id) = answer.routine_id {
        reply["routineId"] = serde_json::json!(routine_id);
    }
    if let Some(token) = answer.token {
        reply["link"] = serde_json::json!(rt.routine_webhook_link(&token));
    }
    Ok(from_serde_value(&reply))
}

fn build_extra_bot_handlers(runtime: &Arc<DesktopBotRuntime>) -> BotHandlerRegistry {
    let mut reg = BotHandlerRegistry::new();
    super::started_chats::register(&mut reg, runtime);
    register_blocking(&mut reg, runtime, "bots:learning:get", learning_get);
    register_blocking(&mut reg, runtime, "bots:learning:undo", learning_undo);
    register_blocking(&mut reg, runtime, "bots:learning:undoInChat", learning_undo_in_chat);
    register_blocking(&mut reg, runtime, "bots:lessons:respond", lessons_respond);
    register_blocking(&mut reg, runtime, "bots:lessons:remove", lessons_remove);
    register_blocking(&mut reg, runtime, "bots:skillProposals:respond", skill_proposals_respond);
    register_blocking(&mut reg, runtime, "bots:routineProposals:respond", routine_proposals_respond);

    // bots:routines:list
    {
        let rt = Arc::clone(runtime);
        reg.register(
            "bots:routines:list",
            Arc::new(move |_owner, input| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let bot_id = extract_bot_id(&input)?;
                    if let Some(host) = host_for_profile(&rt.profile_dir) {
                        let list = host.routines().list(&bot_id);
                        return Ok(from_serde_value(&serde_json::to_value(list).map_err(|e| e.to_string())?));
                    }
                    let tasks: Vec<_> = rt
                        .schedule_store
                        .list()
                        .into_iter()
                        .filter(|t| t.bot_id.as_deref() == Some(bot_id.as_str()))
                        .collect();
                    Ok(from_serde_value(&serde_json::to_value(tasks).map_err(|e| e.to_string())?))
                })
            }),
        );
    }

    // bots:routines:create
    {
        let rt = Arc::clone(runtime);
        reg.register(
            "bots:routines:create",
            Arc::new(move |_owner, input| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let bot_id = extract_bot_id(&input)?;
                    let name = require_string_field(&input, "name")?;
                    let prompt = require_string_field(&input, "prompt")?;
                    let schedule_val = input.get("schedule").ok_or_else(|| "Missing schedule.".to_owned())?;
                    let schedule: BotRoutineSchedule =
                        serde_json::from_value(to_serde_value(schedule_val)).map_err(|e| e.to_string())?;
                    let timezone = input.get("timezone").and_then(Value::as_str).map(str::to_owned);
                    let enabled = input.get("enabled").and_then(Value::as_bool);
                    let host = host_for_profile(&rt.profile_dir)
                        .ok_or_else(|| "Routines are still starting. Try again.".to_owned())?;
                    let created = host.routines().create(BotRoutineCreateInput {
                        bot_id: bot_id.clone(),
                        name: name.clone(),
                        schedule,
                        prompt,
                        timezone,
                        source_proposal_id: None,
                        wake_up: None,
                        enabled,
                    })?;
                    drop(rt.rearm_routine_preflight());
                    Ok(from_serde_value(&serde_json::to_value(&created).map_err(|e| e.to_string())?))
                })
            }),
        );
    }

    // bots:routines:update
    {
        let rt = Arc::clone(runtime);
        reg.register(
            "bots:routines:update",
            Arc::new(move |_owner, input| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let bot_id = extract_bot_id(&input)?;
                    let id = input
                        .get("id")
                        .or_else(|| input.get("routineId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| "Missing routine id.".to_owned())?;
                    let expected_updated_at = input
                        .get("expectedUpdatedAt")
                        .and_then(Value::as_i64)
                        .ok_or_else(|| "Missing expectedUpdatedAt.".to_owned())?;
                    let name = input.get("name").and_then(Value::as_str).map(str::to_owned);
                    let prompt = input.get("prompt").and_then(Value::as_str).map(str::to_owned);
                    let timezone = input.get("timezone").and_then(Value::as_str).map(str::to_owned);
                    let enabled = input.get("enabled").and_then(Value::as_bool);
                    let schedule = match input.get("schedule") {
                        Some(val) if !val.is_null() => {
                            Some(serde_json::from_value(to_serde_value(val)).map_err(|e| e.to_string())?)
                        }
                        _ => None,
                    };
                    let host = host_for_profile(&rt.profile_dir)
                        .ok_or_else(|| "Routines are still starting. Try again.".to_owned())?;
                    let updated = host.routines().update(BotRoutineUpdateInput {
                        bot_id,
                        id,
                        expected_updated_at,
                        name,
                        schedule,
                        prompt,
                        timezone,
                        enabled,
                    })?;
                    drop(rt.rearm_routine_preflight());
                    Ok(from_serde_value(&serde_json::to_value(&updated).map_err(|e| e.to_string())?))
                })
            }),
        );
    }

    // bots:routines:delete
    {
        let rt = Arc::clone(runtime);
        reg.register(
            "bots:routines:delete",
            Arc::new(move |_owner, input| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let bot_id = extract_bot_id(&input)?;
                    let id = input
                        .get("id")
                        .or_else(|| input.get("routineId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| "Missing routine id.".to_owned())?;
                    let expected_updated_at = input.get("expectedUpdatedAt").and_then(Value::as_i64);
                    let host = host_for_profile(&rt.profile_dir)
                        .ok_or_else(|| "Routines are still starting. Try again.".to_owned())?;
                    host.routines().delete(BotRoutineDeleteInput { bot_id, id, expected_updated_at })?;
                    drop(rt.rearm_routine_preflight());
                    Ok(json!({ "ok": true }))
                })
            }),
        );
    }

    // bots:routines:runNow
    {
        let rt = Arc::clone(runtime);
        reg.register(
            "bots:routines:runNow",
            Arc::new(move |_owner, input| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let bot_id = extract_bot_id(&input)?;
                    let id = input
                        .get("id")
                        .or_else(|| input.get("routineId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| "Missing routine id.".to_owned())?;
                    let expected_updated_at = input.get("expectedUpdatedAt").and_then(Value::as_i64);
                    let host = host_for_profile(&rt.profile_dir)
                        .ok_or_else(|| "Routines are still starting. Try again.".to_owned())?;
                    let res = host.routines().run_now(BotRoutineRunNowInput {
                        bot_id,
                        routine_id: id,
                        expected_updated_at,
                    })?;
                    Ok(from_serde_value(&serde_json::to_value(&res).map_err(|e| e.to_string())?))
                })
            }),
        );
    }

    reg
}

// ── Bot pending changes ───────────────────────────────────────────────────────────────────────

struct DesktopPendingChangesPort {
    runtime: Arc<DesktopBotRuntime>,
}

#[async_trait]
impl BotPendingChangeCleanupPort for DesktopPendingChangesPort {
    async fn initialize(&self) -> IpcResult<()> {
        self.runtime.app_service.initialize().map_err(|e| e.to_string())
    }

    async fn stored_ids(&self) -> IpcResult<Vec<String>> {
        self.runtime.bot_store.stored_ids().map_err(|e| e.to_string())
    }

    async fn absent_authorities(&self, ids: &[String]) -> IpcResult<Vec<String>> {
        self.runtime.capability_store.absent_bot_authorities(ids).map_err(|e| e.to_string())
    }
}

/// Mounted Bot IPC handlers + Bot computer handlers + platform capability gate.
pub struct DesktopBotHandlers {
    pub capabilities: BotPlatformCapabilities,
    pub handlers: BotHandlers,
    extra_registry: BotHandlerRegistry,
    pub computer_handlers: Option<Arc<BotComputerHandlers>>,
    pub peers: Arc<DesktopBotPeersService>,
    pub(super) opener: Arc<OnceLock<Arc<dyn aiden_core::Opener>>>,
}

impl DesktopBotHandlers {
    pub fn new(
        platform: Platform,
        runtime: &Arc<DesktopBotRuntime>,
        bubbles: &Arc<DesktopBotBubbles>,
        ui: UiSender,
    ) -> Arc<Self> {
        let capabilities = desktop_bot_platform_capabilities(platform);
        let lookup = Arc::new(DesktopBotLookup { store: Arc::clone(&runtime.bot_store) });
        let avatar_adapter =
            Arc::new(BotAvatarApplicationAdapter::new(Arc::clone(&runtime.avatar_store), "desktop:local"));

        let profile_for_watches = runtime.profile_dir.clone();
        let routine_models_runtime = Arc::clone(runtime);
        let peers = DesktopBotPeersService::shared(runtime);
        let issues = runtime.services.issues.clone();

        let opener: Arc<OnceLock<Arc<dyn aiden_core::Opener>>> = Arc::default();
        let handoff_opener = Arc::new(DesktopBotHandoffOpenPort::new(Arc::clone(runtime), Arc::clone(&opener)));
        let peers_for_factory = Arc::clone(&peers);
        let open_work = Arc::clone(&runtime.open_work);
        let handlers = BotHandlers::builder(capabilities)
            .with_async_mutation_gate(Arc::clone(&runtime.async_mutation_gate))
            .with_access_requests(Arc::new(DesktopAccessRequestPort { runtime: Arc::clone(runtime) }))
            .with_approvals(Arc::clone(&runtime.approvals))
            .with_browser(Arc::new(DesktopBotBrowserPort { runtime: Arc::clone(runtime) }))
            .with_bubbles(bubbles.service_port(), bubbles.window_port())
            .with_connector_watches(Arc::new(move || {
                let host = host_for_profile(&profile_for_watches);
                Box::pin(async move {
                    let host = host.ok_or_else(|| {
                        BotConnectorWatchError::from("Routines are still starting. Try again.".to_owned())
                    })?;
                    Ok(host.connector_watches() as Arc<dyn BotConnectorWatchServicePort>)
                })
            }))
            .with_event_routines(
                runtime.event_routines.clone(),
                Arc::new(DesktopBotEventRoutinesHandlerPort::new(runtime, ui.clone())),
            )
            .with_files(Arc::new(DesktopBotFilePort {
                opener: Arc::clone(&opener),
                managed_workspace: Arc::clone(&runtime.managed_workspace),
            }))
            .with_handoffs(Arc::clone(&runtime.handoffs), handoff_opener)
            .with_health(Arc::new(DesktopBotHealthPort { runtime: Arc::clone(runtime) }))
            .with_issues(Arc::new(DesktopBotIssuePort { service: issues }))
            .with_memory(
                Arc::new(DesktopMemoryService { inner: Arc::clone(&runtime.memory) }),
                Arc::clone(&lookup) as Arc<dyn BotExistsPort>,
            )
            .with_open_work(Arc::new(move || {
                let open_work = Arc::clone(&open_work);
                Box::pin(async move { Ok(open_work as Arc<dyn BotOpenWorkOwnerPort>) })
            }))
            .with_peers(Arc::new(move || {
                let peers = Arc::clone(&peers_for_factory);
                Box::pin(async move { Ok(peers as Arc<dyn BotPeerOwnerPort>) })
            }))
            .with_pending_changes(Arc::new(DesktopPendingChangesPort { runtime: Arc::clone(runtime) }))
            .with_photos(BotPhotoHandlerDeps {
                bots: Arc::clone(&lookup) as Arc<dyn BotPhotoBotLookup>,
                avatar: avatar_adapter,
            })
            .with_plans(Arc::clone(&runtime.plans))
            .with_questions(Arc::clone(&runtime.questions))
            .with_routine_models(Arc::new(move || {
                let rt = Arc::clone(&routine_models_runtime);
                Box::pin(async move {
                    Ok(Arc::new(DesktopBotRoutineModelPort { runtime: rt }) as Arc<dyn BotRoutineModelSettingsPort>)
                })
            }))
            .with_rules(Arc::clone(&runtime.rule_store), Arc::clone(&lookup) as Arc<dyn BotExistsPort>)
            .build();
        let extra_registry = build_extra_bot_handlers(runtime);

        let computer_handlers = if capabilities.bot_computers {
            Some(Arc::new(
                runtime
                    .bot_computers
                    .handlers(lookup as Arc<dyn BotExistsLookup>, Arc::new(DesktopStatusBroadcaster { ui })),
            ))
        } else {
            None
        };

        Arc::new(Self { capabilities, handlers, extra_registry, computer_handlers, peers, opener })
    }

    /// Whether `channel` is mounted on either the core or desktop-extended Bot handler registry.
    pub fn has_channel(&self, channel: &str) -> bool {
        self.handlers.registry().contains(channel) || self.extra_registry.contains(channel)
    }

    /// Invoke any Bot IPC channel through the platform-gated `BotHandlers` registry.
    pub async fn invoke(&self, channel: &str, owner: RendererDocumentOwner, input: Value) -> IpcResult<Value> {
        if !collect_bot_surface_channels(self.capabilities).contains(&channel) {
            return Err("Bot chats are not available on this platform.".to_owned());
        }
        if self.extra_registry.contains(channel) {
            return self.extra_registry.invoke(channel, owner, input).await;
        }
        self.handlers.invoke(channel, owner, input).await
    }

    /// Start the Bot application service and then reconcile dependent subsystems
    /// (`start_bot_application_then_reconcile`).
    pub async fn start_and_reconcile(
        &self,
        runtime: &Arc<DesktopBotRuntime>,
    ) -> (BotStartupOutcome, Result<(), String>) {
        let app_service = runtime.app_service.clone();
        let peers = Arc::clone(&self.peers);
        start_bot_application_then_reconcile(
            self.capabilities.bots,
            move || {
                let app_service = app_service.clone();
                async move { app_service.initialize().map_err(|e| e.to_string()) }
            },
            || Ok(()),
            |context, error| eprintln!("[bots] {context}: {error}"),
            move || {
                let peers = Arc::clone(&peers);
                async move {
                    if peers.reconcile().is_err() {
                        // Reconciliation retries on its own; a first pass never blocks launch.
                    }
                    peers.start();
                    Ok::<(), String>(())
                }
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, AppPaths, LaunchEnv};
    use aiden_bots::types::{BotAvatarAppearance, BotCreateInput};

    fn test_app() -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths {
            user_data: tmp.path().join("user-data"),
            config_dir: tmp.path().join("config"),
            home: tmp.path().to_path_buf(),
        };
        let env = LaunchEnv {
            platform: aiden_core::Platform::MacOs,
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
        (tmp, App::new(paths, env))
    }

    fn create_bot(runtime: &DesktopBotRuntime, id: &str, name: &str) {
        runtime
            .bot_store
            .create_with_id(
                id,
                &BotCreateInput {
                    name: name.to_owned(),
                    description: None,
                    instructions: "Help the person.".to_owned(),
                    avatar: BotAvatarAppearance::default(),
                },
            )
            .expect("bot created");
    }

    #[test]
    fn all_bot_handler_groups_are_mounted_with_real_handlers() {
        let (_tmp, app) = test_app();
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        create_bot(&runtime, "bot-a", "Alpha");
        runtime.managed_workspace.provision("bot-a", None).expect("managed workspace provisioned");
        let handlers: Arc<DesktopBotHandlers> = app.services.bots.handlers.clone();

        // Every group this brief owns is registered on the real handler bundle.
        let owner = RendererDocumentOwner::always_live();
        for channel in [
            "bots:answerAccessRequest",
            "bots:browser:workspace",
            "bots:health:report",
            "bots:health:check",
            "bots:issues:list",
            "bots:issues:act",
            "bots:memory:get",
            "bots:memory:edit",
            "bots:openWork:snapshot",
            "bots:openWork:mutate",
            "bots:openWork:evidence",
            "bots:pendingChanges:retired",
            "bots:peers:settings",
            "bots:peers:catalog",
            "bots:peers:mutate",
            "bots:peers:exchanges",
            "bots:peers:exchange",
            "bots:peers:stop",
            "bots:peers:evidence",
            "bots:eventRoutines:list",
            "bots:eventRoutines:create",
            "bots:eventRoutines:update",
            "bots:eventRoutines:remove",
            "bots:eventRoutines:rotateLink",
        ] {
            assert!(handlers.handlers.registry().contains(channel), "{channel} must be mounted");
        }

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            // Browser workspace: real managed workspace for an existing Bot, null for a missing one.
            let workspace = handlers
                .invoke("bots:browser:workspace", owner.clone(), json!("bot-a"))
                .await
                .expect("browser workspace");
            let workspace_id = workspace.get("workspaceId").and_then(Value::as_str).expect("workspace id").to_owned();
            assert!(
                aiden_browser::bot_workspaces::browser_workspaces_of_bot("bot-a").contains(&workspace_id),
                "the Bot's browser workspace is registered with the browser service"
            );
            let missing = handlers
                .invoke("bots:browser:workspace", owner.clone(), json!("bot-missing"))
                .await
                .expect("missing workspace");
            assert!(missing.is_null());

            // Health: real check reports a Bot state and stores it for the report channel.
            let check = handlers
                .invoke("bots:health:check", owner.clone(), json!({ "botId": "bot-a" }))
                .await
                .expect("health check");
            assert_eq!(check.get("botId").and_then(Value::as_str), Some("bot-a"));
            assert!(check.get("results").and_then(Value::as_array).is_some_and(|rows| !rows.is_empty()));
            let report = handlers
                .invoke("bots:health:report", owner.clone(), json!({ "botId": "bot-a" }))
                .await
                .expect("health report");
            assert_eq!(report.get("botId").and_then(Value::as_str), Some("bot-a"));

            // Memory: an existing Bot's memory view is returned; an unknown Bot is refused.
            let memory = handlers.invoke("bots:memory:get", owner.clone(), json!("bot-a")).await.expect("memory get");
            assert_eq!(memory.get("botId").and_then(Value::as_str), Some("bot-a"));
            let unknown = handlers.invoke("bots:memory:get", owner.clone(), json!("bot-missing")).await;
            assert!(unknown.is_err());

            // Open work: the real service answers a snapshot for the Bot.
            let snapshot = handlers
                .invoke("bots:openWork:snapshot", owner.clone(), json!({ "botId": "bot-a" }))
                .await
                .expect("open work snapshot");
            assert!(snapshot.get("items").and_then(Value::as_array).is_some());
            assert_eq!(snapshot.get("botId").and_then(Value::as_str), Some("bot-a"));

            // Issues: the real issue service answers an (empty) list.
            let issues = handlers
                .invoke("bots:issues:list", owner.clone(), json!({ "botId": "bot-a" }))
                .await
                .expect("issues list");
            assert_eq!(issues, Value::Array(Vec::new()));

            // Pending changes: retirement check over the real stores accepts an empty identity list.
            let retired = handlers
                .invoke("bots:pendingChanges:retired", owner.clone(), Value::Array(Vec::new()))
                .await
                .expect("pending changes retired");
            assert_eq!(retired, Value::Array(Vec::new()));

            // Event routines: list over the real event routine store.
            let routines = handlers
                .invoke("bots:eventRoutines:list", owner.clone(), json!({ "botId": "bot-a" }))
                .await
                .expect("event routines list");
            assert_eq!(routines, Value::Array(Vec::new()));

            // Access request: a wait id that is not waiting answers answered: false.
            let answer = handlers
                .invoke(
                    "bots:answerAccessRequest",
                    owner.clone(),
                    json!({ "botId": "bot-a", "waitId": "wait-missing", "choice": "not_now" }),
                )
                .await
                .expect("access request answer");
            assert_eq!(answer.get("answered").and_then(Value::as_bool), Some(false));

            // Peers handlers are covered by bots::peers tests; here prove a real handler call works.
            let peers = handlers
                .invoke("bots:peers:settings", owner, json!({ "botId": "bot-a" }))
                .await
                .expect("peers settings");
            assert_eq!(peers.get("botId").and_then(Value::as_str), Some("bot-a"));
        });
        drop(rt);
    }

    fn test_app_with_configured_bot() -> (tempfile::TempDir, App, BotDefinition) {
        let (tmp, mut app) = test_app();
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
        let runtime = &app.services.bots.runtime;
        runtime.app_service.initialize().expect("initialize");
        app.services.bots.acknowledge_notice("continue_full", false).expect("notice");
        let catalog = runtime.capability_catalog_snapshot().expect("catalog");
        let (provider_id, model_id) = catalog
            .catalog
            .providers
            .iter()
            .find_map(|p| p.models.first().map(|m| (p.id.clone(), m.id.clone())))
            .expect("provider in catalog");
        let bot = runtime
            .app_service
            .create_bot(aiden_bots::application_service::CreateBotApplicationInput {
                audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                bot_id: None,
                bot: BotCreateInput::new("Health Bot", "Check health."),
                access: Some(aiden_bots::application_service::AppBotAccessUpdate {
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

    #[test]
    fn health_check_reports_connection_and_provider_faults() {
        let (_tmp, mut app, bot) = test_app_with_configured_bot();
        let handlers = app.services.bots.handlers.clone();
        let owner = RendererDocumentOwner::always_live();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");

        rt.block_on(async {
            // Healthy baseline: model, provider auth, and connections are all Ok.
            let ok_report = handlers
                .invoke("bots:health:check", owner.clone(), json!({ "botId": bot.id }))
                .await
                .expect("health check");
            let results = ok_report.get("results").and_then(Value::as_array).expect("results");
            assert!(
                results.iter().any(|r| r.get("id").and_then(Value::as_str) == Some("provider_auth")
                    && r.get("status").and_then(Value::as_str) == Some("ok")),
                "provider_auth must be ok: {results:?}"
            );
            assert!(
                results.iter().any(|r| r.get("id").and_then(Value::as_str) == Some("connections")
                    && r.get("status").and_then(Value::as_str) == Some("ok")),
                "connections must be ok: {results:?}"
            );

            // Under Full access a server that can't be reached is no reason to bother the person.
            let set_servers = |servers: aiden_json::Value| {
                app.services
                    .stores
                    .portable
                    .update(
                        |doc| {
                            doc.as_object_mut().expect("portable object").insert("mcpServers", servers.clone());
                            Ok(())
                        },
                        &|| true,
                        None,
                    )
                    .expect("save servers");
            };
            set_servers(aiden_json::json!([{
                "id": "linear-srv", "name": "Linear", "transport": "stdio",
                "command": "linear-mcp", "args": [], "enabled": true
            }]));
            let connections = async |bot_id: &str| {
                let report = handlers
                    .invoke("bots:health:check", owner.clone(), json!({ "botId": bot_id }))
                    .await
                    .expect("health check");
                let results = report.get("results").and_then(Value::as_array).expect("results");
                results.iter().find(|r| r.get("id").and_then(Value::as_str) == Some("connections")).cloned()
            };
            let status = |result: &Option<Value>| {
                result.as_ref().and_then(|r| r.get("status").and_then(Value::as_str).map(str::to_owned))
            };
            assert_eq!(status(&connections(&bot.id).await).as_deref(), Some("ok"));

            // Remove the saved provider -> provider auth / model reports NeedsYou.
            app.services
                .stores
                .portable
                .update(
                    |doc| {
                        if let Some(obj) = doc.as_object_mut() {
                            obj.insert("providers", aiden_json::Value::Array(Vec::new()));
                        }
                        Ok(())
                    },
                    &|| true,
                    None,
                )
                .expect("clear providers");
            app.reload_providers();
            let signed_out = handlers
                .invoke("bots:health:check", owner, json!({ "botId": bot.id }))
                .await
                .expect("signed out check");
            let results = signed_out.get("results").and_then(Value::as_array).expect("results");
            assert!(
                results.iter().any(|r| {
                    matches!(r.get("id").and_then(Value::as_str), Some("model" | "provider_auth"))
                        && r.get("status").and_then(Value::as_str) == Some("needs_you")
                }),
                "missing/signed-out provider must report needs_you: {results:?}"
            );
        });
    }

    #[test]
    fn learning_lessons_skill_proposals_and_open_handoff_handlers_work() {
        let (_tmp, app, bot) = test_app_with_configured_bot();
        let runtime = Arc::clone(&app.services.bots.runtime);
        let handlers = app.services.bots.handlers.clone();
        let owner = RendererDocumentOwner::always_live();

        for channel in [
            "bots:openHandoff",
            "bots:learning:get",
            "bots:learning:undo",
            "bots:learning:undoInChat",
            "bots:lessons:respond",
            "bots:lessons:remove",
            "bots:skillProposals:respond",
            "bots:routines:list",
            "bots:routines:create",
            "bots:routines:update",
            "bots:routines:delete",
            "bots:routines:runNow",
            "bots:connectorWatches:create",
            "bots:connectorWatches:update",
            "bots:connectorWatches:remove",
            "bots:routineModels:save",
        ] {
            assert!(handlers.has_channel(channel), "{channel} must be mounted on DesktopBotHandlers");
        }

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        rt.block_on(async {
            // Seed a memory entry, edit it via bots:memory:edit, verify bots:learning:get + undo.
            runtime
                .memory
                .apply(
                    &bot.id,
                    aiden_bots::memory::BotMemoryTarget::Memory,
                    &[aiden_bots::memory::BotMemoryOperation::Add { content: "Likes green tea.".to_owned() }],
                    &Default::default(),
                )
                .expect("add memory");
            let view = runtime.memory.view(&bot.id).expect("memory view");
            let entry_id = view.memory.entries[0].id.clone();
            let before = crate::bots::tools::memory_text_from_view(&view);
            let _ = handlers
                .invoke(
                    "bots:memory:edit",
                    owner.clone(),
                    json!({
                        "botId": bot.id,
                        "edit": {
                            "kind": "replace",
                            "target": "memory",
                            "entryId": entry_id,
                            "text": "Likes oolong tea."
                        }
                    }),
                )
                .await
                .expect("memory edit");
            let after = crate::bots::tools::memory_text_from_view(&runtime.memory.view(&bot.id).expect("view"));
            runtime
                .services
                .record_learning_change(aiden_bots::learning::BotLearningChangeInput {
                    bot_id: bot.id.clone(),
                    kind: "memory_tidy".to_owned(),
                    summary: "Tidied memory".to_owned(),
                    target: aiden_bots::learning::BotLearningTarget::Memory,
                    before: Some(before),
                    after: Some(after),
                    fingerprint_before: None,
                })
                .expect("record tidy");

            let learning = handlers
                .invoke("bots:learning:get", owner.clone(), json!({ "botId": bot.id }))
                .await
                .expect("learning get");
            let changes = learning.get("changes").and_then(Value::as_array).expect("changes");
            assert_eq!(changes.len(), 1);
            let change_id = changes[0].get("id").and_then(Value::as_str).expect("change id").to_owned();

            let undone = handlers
                .invoke("bots:learning:undo", owner.clone(), json!({ "botId": bot.id, "changeId": change_id }))
                .await
                .expect("learning undo");
            assert_eq!(undone.get("ok").and_then(Value::as_bool), Some(true));
            let restored = runtime.memory.view(&bot.id).expect("restored memory");
            assert_eq!(restored.memory.entries[0].text, "Likes green tea.");

            // Lessons: respond & remove update store and record learning history.
            let added_lesson = runtime
                .services
                .lessons
                .add(
                    &bot.id,
                    aiden_bots::lessons::BotLessonAddInput {
                        scope: aiden_bots::lessons::BotLessonScope::Bot,
                        cue: "Formatting".to_owned(),
                        lesson: "Keep answers short.".to_owned(),
                        component: "output_format".to_owned(),
                        evidence: vec!["run-1".to_owned()],
                        verdict: "helped".to_owned(),
                        source: "reflection".to_owned(),
                        status: aiden_bots::lessons::BotLessonStatus::Proposed,
                        retires: None,
                    },
                )
                .expect("add lesson");
            let lesson_id = match added_lesson {
                aiden_bots::lessons::BotLessonAddOutcome::Added { lesson, .. } => lesson.id,
                other => panic!("expected lesson added, got {other:?}"),
            };
            let accepted = handlers
                .invoke(
                    "bots:lessons:respond",
                    owner.clone(),
                    json!({ "botId": bot.id, "lessonId": lesson_id, "decision": "keep" }),
                )
                .await
                .expect("lesson respond");
            assert_eq!(accepted.get("status").and_then(Value::as_str), Some("active"));
            let removed = handlers
                .invoke("bots:lessons:remove", owner.clone(), json!({ "botId": bot.id, "lessonId": lesson_id }))
                .await
                .expect("lesson remove");
            assert_eq!(removed.get("ok").and_then(Value::as_bool), Some(true));

            // Skill proposals: respond("add") writes SKILL.md on disk and records in learning history.
            let proposed = runtime
                .services
                .skill_proposals
                .propose(
                    &bot.id,
                    &aiden_bots::skills::BotSkillDraft {
                        name: "daily-brief".to_owned(),
                        description: "Summarize the day.".to_owned(),
                        instructions: "Check calendar and tasks.".to_owned(),
                    },
                    Some("Helpful each morning."),
                )
                .expect("propose skill");
            let proposal_id = match proposed {
                aiden_bots::skills::BotSkillProposeOutcome::Ok { proposal_id, .. } => proposal_id,
                other => panic!("expected skill proposed, got {other:?}"),
            };
            let responded = handlers
                .invoke(
                    "bots:skillProposals:respond",
                    owner.clone(),
                    json!({ "botId": bot.id, "proposalId": proposal_id, "decision": "add" }),
                )
                .await
                .expect("skill proposal respond");
            assert_eq!(responded.get("status").and_then(Value::as_str), Some("added"));
            let home = runtime.managed_workspace.resolve(&bot.id).expect("home");
            let skill_file =
                aiden_bots::skills::bot_home_skill_file(std::path::Path::new(&home.home_path), "daily-brief");
            assert!(skill_file.exists(), "SKILL.md must be written on disk at {}", skill_file.display());

            // bots:openHandoff with unknown id returns cleanly (exercising the mounted handler).
            let handoff_res = handlers
                .invoke("bots:openHandoff", owner, json!({ "botId": bot.id, "waitId": "missing" }))
                .await
                .expect("openHandoff");
            assert_eq!(handoff_res.get("opened").and_then(Value::as_str), Some("none"));
        });
    }

    fn test_app_with_configured_bot_and_opener()
    -> (tempfile::TempDir, App, BotDefinition, Arc<aiden_core::RecordingOpener>) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let opener = Arc::new(aiden_core::RecordingOpener::default());
        let paths = AppPaths {
            user_data: tmp.path().join("user-data"),
            config_dir: tmp.path().join("config"),
            home: tmp.path().to_path_buf(),
        };
        let env = LaunchEnv {
            platform: aiden_core::Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::clone(&opener) as Arc<dyn aiden_core::Opener>,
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
        .expect("save provider");
        app.reload_providers();
        let runtime = &app.services.bots.runtime;
        runtime.app_service.initialize().expect("initialize");
        app.services.bots.acknowledge_notice("continue_full", false).expect("notice");
        let catalog = runtime.capability_catalog_snapshot().expect("catalog");
        let (provider_id, model_id) = catalog
            .catalog
            .providers
            .iter()
            .find_map(|p| p.models.first().map(|m| (p.id.clone(), m.id.clone())))
            .expect("provider in catalog");
        let bot = runtime
            .app_service
            .create_bot(aiden_bots::application_service::CreateBotApplicationInput {
                audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                bot_id: None,
                bot: BotCreateInput::new("Handler Bot", "Verify handlers."),
                access: Some(aiden_bots::application_service::AppBotAccessUpdate {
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
        (tmp, app, bot, opener)
    }

    fn solid_png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(width, height, image::Rgb(rgb));
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img).write_to(&mut cursor, image::ImageFormat::Png).expect("encode test png");
        cursor.into_inner()
    }

    #[test]
    fn photo_set_remove_canonical_photo_and_bot_look_persist() {
        use aiden_feature_bots::bot_profile_photo::{BotProfilePhotoHost, ChosenPhotoFile, choose_photo, remove_photo};
        use aiden_feature_bots::sprite::{BotAvatar, BotAvatarColor, BotAvatarShape};

        let (_tmp, mut app, bot) = test_app_with_configured_bot();
        let handlers = app.services.bots.handlers.clone();
        let owner = RendererDocumentOwner::always_live();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");

        app.open_bot_route(&bot.id);
        app.sync();

        // Initially no photo is set: both IPC canonical photo and UI host return None/null.
        let initial = rt
            .block_on(handlers.invoke("bots:getCanonicalPhoto", owner.clone(), json!(bot.id)))
            .expect("initial canonical photo");
        assert!(initial.is_null(), "bot without photo must return null: {initial:?}");
        assert!(BotProfilePhotoHost::canonical_photo(&app, &bot.id).is_none());

        // Set a valid non-512x512 PNG photo through the real profile-photo host flow (normalizes to 512x512).
        choose_photo(&mut app, ChosenPhotoFile::new("red.png", "image/png", solid_png(4, 4, [220, 40, 40])));
        crate::bots::bubble_feed::sync(&mut app, None);
        assert!(!app.bots_ui.photo_ui.photo_busy);
        let projected = rt
            .block_on(handlers.invoke("bots:getCanonicalPhoto", owner.clone(), json!(bot.id)))
            .expect("canonical photo after set");
        let rev1 = projected.get("assetRevision").and_then(Value::as_str).expect("assetRevision after set").to_owned();
        let data_url_1 = projected.get("dataUrl").and_then(Value::as_str).expect("dataUrl after set").to_owned();
        assert!(!rev1.is_empty());
        assert!(data_url_1.starts_with("data:image/png;base64,"), "unexpected dataUrl: {data_url_1}");
        let ui_photo = BotProfilePhotoHost::canonical_photo(&app, &bot.id).expect("cached UI photo after set");
        assert_eq!(ui_photo.asset_revision, rev1);
        assert_eq!(ui_photo.data_url, data_url_1);
        assert!(BotProfilePhotoHost::photo_pixels(&app, &bot.id).is_some());

        // Invalid bytes / non-image file is refused before overwriting the saved photo.
        let toasts_before = app.live_toasts().len();
        choose_photo(&mut app, ChosenPhotoFile::new("bad.png", "image/png", b"not-a-real-png".to_vec()));
        assert!(app.live_toasts().len() > toasts_before, "invalid photo upload must surface an error toast");
        let unchanged = rt
            .block_on(handlers.invoke("bots:getCanonicalPhoto", owner.clone(), json!(bot.id)))
            .expect("canonical photo after refused upload");
        assert_eq!(unchanged.get("assetRevision").and_then(Value::as_str), Some(rev1.as_str()));

        // Replacing with a second distinct rectangular PNG updates the canonical revision and data URL.
        choose_photo(&mut app, ChosenPhotoFile::new("blue.png", "image/png", solid_png(120, 80, [40, 80, 220])));
        crate::bots::bubble_feed::sync(&mut app, None);
        let replaced = rt
            .block_on(handlers.invoke("bots:getCanonicalPhoto", owner.clone(), json!(bot.id)))
            .expect("canonical photo after replace");
        let rev2 =
            replaced.get("assetRevision").and_then(Value::as_str).expect("assetRevision after replace").to_owned();
        assert_ne!(rev2, rev1, "replacing photo must advance assetRevision");
        assert_ne!(replaced.get("dataUrl").and_then(Value::as_str), Some(data_url_1.as_str()));

        // Removing the photo clears both the avatar store projection and the cached UI photo.
        remove_photo(&mut app);
        crate::bots::bubble_feed::sync(&mut app, None);
        let removed = rt
            .block_on(handlers.invoke("bots:getCanonicalPhoto", owner.clone(), json!(bot.id)))
            .expect("canonical photo after remove");
        assert!(removed.is_null(), "removed photo must return null: {removed:?}");
        assert!(BotProfilePhotoHost::canonical_photo(&app, &bot.id).is_none());

        // Removing when already absent is an idempotent no-op with no error toast.
        let toasts_after_remove = app.live_toasts().len();
        remove_photo(&mut app);
        assert_eq!(app.live_toasts().len(), toasts_after_remove);

        // Changing and resetting the Bot look persists into the real BotStore.
        let custom_look = BotAvatar { version: 1, color: BotAvatarColor::Coral, shape: BotAvatarShape::Hex };
        BotProfilePhotoHost::save_look(&mut app, &bot.id, custom_look.clone());
        let saved = app.services.bots.runtime.bot_store.get(&bot.id).expect("read bot").expect("bot exists");
        assert_eq!(crate::hosts::bots::ui_avatar(&saved.avatar), custom_look);
        assert_eq!(BotProfilePhotoHost::bot(&app).expect("active ui bot").avatar, custom_look);

        let default_look = BotAvatar::default();
        BotProfilePhotoHost::save_look(&mut app, &bot.id, default_look.clone());
        let reset = app.services.bots.runtime.bot_store.get(&bot.id).expect("read bot").expect("bot exists");
        assert_eq!(crate::hosts::bots::ui_avatar(&reset.avatar), default_look);
    }

    #[test]
    fn open_handoff_routes_browser_computer_external_and_refused_cards() {
        use aiden_bot_computers::shared::BotComputerController;
        use aiden_bot_computers::types::{
            BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerRunState,
            BotComputerSshEndpoint, BotComputerStartReason, BotComputerStatus, BotComputerTakeOverSource,
            BotComputerVncEndpoint,
        };
        use aiden_bot_runtime::bot_handoffs::BotHandoffRequest;
        use aiden_bot_runtime::contracts::{BotHandoffKind, BotHandoffSource, BotHandoffTarget, HandoffOpenUrl};
        use aiden_core::OpenRequest;
        use std::sync::Mutex;

        struct FakeComputerHost {
            started: Mutex<Vec<(String, BotComputerStartReason)>>,
            commands: Mutex<Vec<String>>,
        }

        impl BotComputerHandoffHost for FakeComputerHost {
            fn computer(&self, bot_id: &str) -> BoxFuture<'static, Option<BotComputerStatus>> {
                let bot_id = bot_id.to_owned();
                Box::pin(async move {
                    Some(BotComputerStatus {
                        bot_id,
                        vm_name: "aiden-bot-test".to_owned(),
                        state: BotComputerRunState::Stopped,
                        base_build: "v1".to_owned(),
                        outdated: false,
                        last_used_at: None,
                        controller: BotComputerController::Bot,
                        activity: None,
                    })
                })
            }

            fn ensure_running(
                &self,
                bot_id: &str,
                reason: BotComputerStartReason,
            ) -> BoxFuture<'static, Result<BotComputerConnection, BotComputerError>> {
                self.started
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((bot_id.to_owned(), reason));
                Box::pin(async move {
                    Ok(BotComputerConnection {
                        vm_name: "aiden-bot-test".to_owned(),
                        ip: "127.0.0.1".to_owned(),
                        vnc: BotComputerVncEndpoint {
                            host: "127.0.0.1".to_owned(),
                            port: 5900,
                            password: String::new(),
                        },
                        ssh: BotComputerSshEndpoint { host: "127.0.0.1".to_owned(), user: "bot".to_owned() },
                    })
                })
            }

            fn run_guest_command(
                &self,
                _bot_id: &str,
                command: &str,
                _timeout_ms: u64,
                _max_output_bytes: usize,
            ) -> BoxFuture<'static, Result<BotComputerGuestCommandResult, BotComputerError>> {
                self.commands.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(command.to_owned());
                Box::pin(async move {
                    Ok(BotComputerGuestCommandResult {
                        stdout: String::new(),
                        stderr: String::new(),
                        exit_code: Some(0),
                        timed_out: false,
                        truncated: false,
                    })
                })
            }
        }

        let (_tmp, app, bot, opener) = test_app_with_configured_bot_and_opener();
        let runtime = Arc::clone(&app.services.bots.runtime);
        let handlers = app.services.bots.handlers.clone();
        let owner = RendererDocumentOwner::always_live();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");

        let make_handoff = |wait_id: &str,
                            kind: BotHandoffKind,
                            target: Option<BotHandoffTarget>,
                            source: BotHandoffSource,
                            url: Option<&str>| {
            BotHandoffRequest {
                bot_id: bot.id.clone(),
                wait_id: wait_id.to_owned(),
                tool_call_id: format!("call-{wait_id}"),
                kind,
                action: format!("Action for {wait_id}"),
                why: None,
                open: url.map(|u| HandoffOpenUrl { url: u.to_owned() }),
                origin: None,
                target,
                source,
                rule: None,
                browser_target: None,
                signal: None,
            }
        };

        rt.block_on(async {
            // 1. Browser hand-offs (sign-in + action) route through the Bot browser opener with exact hold kinds.
            runtime.services.set_browser_handoff_opener(Some(Arc::new(|_, _, _, _, _| Box::pin(async { Ok(true) }))));
            let sign_in_wait = runtime.handoffs.request(make_handoff(
                "wait-browser-signin",
                BotHandoffKind::SignIn,
                Some(BotHandoffTarget::Browser),
                BotHandoffSource::Tool,
                Some("https://accounts.example.com/login"),
            ));
            let action_wait = runtime.handoffs.request(make_handoff(
                "wait-browser-action",
                BotHandoffKind::Action,
                Some(BotHandoffTarget::Browser),
                BotHandoffSource::Tool,
                Some("https://app.example.com/review"),
            ));
            let opened_signin = handlers
                .invoke("bots:openHandoff", owner.clone(), json!({ "botId": bot.id, "waitId": "wait-browser-signin" }))
                .await
                .expect("open browser sign-in");
            assert_eq!(opened_signin.get("opened").and_then(Value::as_str), Some("browser"));
            let opened_action = handlers
                .invoke("bots:openHandoff", owner.clone(), json!({ "botId": bot.id, "waitId": "wait-browser-action" }))
                .await
                .expect("open browser action");
            assert_eq!(opened_action.get("opened").and_then(Value::as_str), Some("browser"));
            let browser_reqs = runtime.services.browser_handoff_requests();
            assert_eq!(browser_reqs.len(), 2);
            assert_eq!(browser_reqs[0].wait_id, "wait-browser-signin");
            assert_eq!(browser_reqs[0].hold, "sign_in");
            assert_eq!(browser_reqs[0].url.as_deref(), Some("https://accounts.example.com/login"));
            assert_eq!(browser_reqs[1].wait_id, "wait-browser-action");
            assert_eq!(browser_reqs[1].hold, "handoff");
            assert!(opener.requests().is_empty(), "browser hand-offs must not invoke external opener");

            // When the Bot browser declines a sign-in card, it refuses cleanly instead of falling back externally.
            runtime.services.set_browser_handoff_opener(Some(Arc::new(|_, _, _, _, _| Box::pin(async { Ok(false) }))));
            let declined_signin = handlers
                .invoke("bots:openHandoff", owner.clone(), json!({ "botId": bot.id, "waitId": "wait-browser-signin" }))
                .await
                .expect("declined sign-in");
            assert_eq!(declined_signin.get("opened").and_then(Value::as_str), Some("none"));
            assert!(opener.requests().is_empty());

            // 2. External hand-off opens safe https URL via the host opener; Rule source and unsafe URLs are refused.
            let external_wait = runtime.handoffs.request(make_handoff(
                "wait-external-ok",
                BotHandoffKind::Action,
                None,
                BotHandoffSource::Tool,
                Some("https://example.com/confirm"),
            ));
            let rule_wait = runtime.handoffs.request(make_handoff(
                "wait-rule-refused",
                BotHandoffKind::Action,
                None,
                BotHandoffSource::Rule,
                Some("https://example.com/rule-blocked"),
            ));
            let unsafe_wait = runtime.handoffs.request(make_handoff(
                "wait-unsafe-refused",
                BotHandoffKind::Action,
                None,
                BotHandoffSource::Tool,
                Some("javascript:alert(1)"),
            ));

            let opened_ext = handlers
                .invoke("bots:openHandoff", owner.clone(), json!({ "botId": bot.id, "waitId": "wait-external-ok" }))
                .await
                .expect("open external handoff");
            assert_eq!(opened_ext.get("opened").and_then(Value::as_str), Some("external"));
            assert_eq!(opener.requests(), vec![OpenRequest::Url("https://example.com/confirm".to_owned())]);

            let refused_rule = handlers
                .invoke("bots:openHandoff", owner.clone(), json!({ "botId": bot.id, "waitId": "wait-rule-refused" }))
                .await
                .expect("rule handoff");
            assert_eq!(refused_rule.get("opened").and_then(Value::as_str), Some("none"));

            let refused_unsafe = handlers
                .invoke("bots:openHandoff", owner.clone(), json!({ "botId": bot.id, "waitId": "wait-unsafe-refused" }))
                .await
                .expect("unsafe handoff");
            assert_eq!(refused_unsafe.get("opened").and_then(Value::as_str), Some("none"));
            assert_eq!(opener.requests().len(), 1, "rule and unsafe hand-offs must never reach the external opener");

            // 3. Computer hand-off: without a provisioned computer, bots:openHandoff safely returns "none" without
            //    starting a VM or opening externally; with a stand-in computer host, opening hands over screen control
            //    and answering the card via bots:answerHandoff returns control to the Bot.
            let computer_wait = runtime.handoffs.request(make_handoff(
                "wait-computer-signin",
                BotHandoffKind::SignIn,
                Some(BotHandoffTarget::Computer),
                BotHandoffSource::Tool,
                Some("https://idp.example.com/sso"),
            ));
            let no_vm_open = handlers
                .invoke("bots:openHandoff", owner.clone(), json!({ "botId": bot.id, "waitId": "wait-computer-signin" }))
                .await
                .expect("computer handoff without computer");
            assert_eq!(no_vm_open.get("opened").and_then(Value::as_str), Some("none"));
            assert_eq!(opener.requests().len(), 1);

            let fake_host = Arc::new(FakeComputerHost { started: Mutex::default(), commands: Mutex::default() });
            let control = runtime.bot_computers.tool_services().control;
            let computer_opener = create_bot_computer_handoff_opener(BotComputerHandoffDeps {
                host: Arc::clone(&fake_host) as Arc<dyn BotComputerHandoffHost>,
                control: control.clone(),
                handoffs: (*runtime.handoffs).clone(),
                enabled: true,
                on_error: None,
            });
            let mut openers = BotHandoffOpeners::new(
                |_| Box::pin(async { Err(BotError::new("external must not run")) }),
                |_| Box::pin(async { Ok(()) }),
            );
            openers.bot_computer = Some(Arc::new(move |b_id: &str, w_id: &str, url: Option<&str>| {
                computer_opener(b_id.to_owned(), w_id.to_owned(), url.map(str::to_owned))
            }));
            let prompt = runtime.handoffs.get(&bot.id, "wait-computer-signin").expect("computer prompt");
            let opened_computer =
                open_bot_handoff(&prompt, BotHandoffOpenFrom::Desktop, &openers).await.expect("open computer");
            assert_eq!(opened_computer, BotHandoffOpened::Computer);
            assert_eq!(control.controller(&bot.id), BotComputerController::Person);
            assert_eq!(control.taken_over_by(&bot.id), Some(BotComputerTakeOverSource::SignIn));
            let started = fake_host.started.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            assert_eq!(started, vec![(bot.id.clone(), BotComputerStartReason::Viewer)]);
            let guest_cmds = fake_host.commands.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            assert!(
                guest_cmds.iter().any(|cmd| cmd.contains("https://idp.example.com/sso")),
                "Safari open command must include the sign-in URL: {guest_cmds:?}"
            );

            // Settling the card via bots:answerHandoff gives computer control back to the Bot.
            let answered = handlers
                .invoke(
                    "bots:answerHandoff",
                    owner.clone(),
                    json!({ "botId": bot.id, "waitId": "wait-computer-signin", "outcome": "done" }),
                )
                .await
                .expect("answer computer handoff");
            assert_eq!(answered.get("answered").and_then(Value::as_bool), Some(true));
            tokio::task::yield_now().await;
            assert_eq!(control.controller(&bot.id), BotComputerController::Bot);

            // Settle remaining hand-off waits cleanly.
            for wait_id in [
                "wait-browser-signin",
                "wait-browser-action",
                "wait-external-ok",
                "wait-rule-refused",
                "wait-unsafe-refused",
            ] {
                let _ = handlers
                    .invoke(
                        "bots:answerHandoff",
                        owner.clone(),
                        json!({ "botId": bot.id, "waitId": wait_id, "outcome": "skipped" }),
                    )
                    .await
                    .expect("settle handoff");
            }
            let (r1, r2, r3, r4, r5, r6) =
                tokio::join!(sign_in_wait, action_wait, external_wait, rule_wait, unsafe_wait, computer_wait);
            for settled in [r1, r2, r3, r4, r5, r6] {
                assert!(settled.is_ok(), "every hand-off wait must settle cleanly: {settled:?}");
            }
        });
    }

    #[test]
    fn grouped_approval_answers_settle_every_wait_in_the_group() {
        use aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer;
        use aiden_bot_runtime::bot_approvals::{BotApprovalOffer, BotApprovalRequest};
        use aiden_feature_bots_pages::chat_pane::BotChatPaneAction;
        use aiden_rune_test::Harness;
        use std::time::Duration;

        let (_tmp, mut app, bot) = test_app_with_configured_bot();
        let runtime = Arc::clone(&app.services.bots.runtime);
        let handlers = app.services.bots.handlers.clone();
        let owner = RendererDocumentOwner::always_live();
        app.open_bot_route(&bot.id);
        let mut h = Harness::mount(app, |_, _| rune::el(), (1280.0, 800.0), false);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");

        let make_req = |wait_id: &str, call_id: &str, args_hash: &str, always: Option<BotApprovalOffer>| {
            let mut req =
                BotApprovalRequest::new(&bot.id, wait_id, call_id, "shell", "Run git status", "fp-git-status");
            req.arguments_hash = Some(args_hash.to_owned());
            req.run_hash = Some("run-hash-1".to_owned());
            req.always = always;
            req
        };

        rt.block_on(async {
            // 1. Grouped Allow (with Always on the card): answering once must settle ALL 3 waits cleanly.
            let offer = Some(BotApprovalOffer { key: "shell:git-status".to_owned(), count: 1 });
            let w1 = runtime.approvals.request(make_req("grp-w1", "c1", "args-a", offer.clone()));
            let w2 = runtime.approvals.request(make_req("grp-w2", "c2", "args-a", offer.clone()));
            let w3 = runtime.approvals.request(make_req("grp-w3", "c3", "args-a", offer));

            h.update(|s, tx| {
                crate::bots::live::poll(s, tx);
            });
            assert_eq!(h.state().bots_ui.chat_pane.approvals.prompts().len(), 3);
            assert_eq!(
                h.state().bots_ui.chat_pane.approval_groups().len(),
                1,
                "identical pending approvals must group into one card"
            );

            h.update(|s, _| {
                let effects =
                    s.bots_ui.chat_pane.handle_action(BotChatPaneAction::ChooseAlways { wait_id: "grp-w1".to_owned() });
                assert_eq!(effects.len(), 3, "answering a 3-wait group must emit 3 Approve effects");
                crate::bots::ui::run_effects(s, effects);
            });

            let (r1, r2, r3) = tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(w1, w2, w3) })
                .await
                .expect("every wait in the group must settle without hanging");
            let answers =
                [r1.expect("w1 settled").answer, r2.expect("w2 settled").answer, r3.expect("w3 settled").answer];
            assert_eq!(
                answers.iter().filter(|answer| **answer == BotApprovalAnswer::AllowAlways).count(),
                1,
                "first wait in the group receives AllowAlways: {answers:?}"
            );
            assert_eq!(
                answers.iter().filter(|answer| **answer == BotApprovalAnswer::Allow).count(),
                2,
                "remaining waits in the group settle with Allow: {answers:?}"
            );
            assert!(runtime.approvals.pending(Some(&bot.id)).is_empty());
            assert!(h.state().bots_ui.chat_pane.approvals.prompts().is_empty());
            assert!(h.state().bots_ui.chat_pane.answering_approval_waits.is_empty());
            assert!(h.state().bots_ui.chat_pane.approval_errors.is_empty());

            // 2. Grouped Deny: answering once denies every wait in the group.
            let d1 = runtime.approvals.request(make_req("grp-d1", "d1", "args-b", None));
            let d2 = runtime.approvals.request(make_req("grp-d2", "d2", "args-b", None));
            h.update(|s, tx| {
                crate::bots::live::poll(s, tx);
            });
            assert_eq!(h.state().bots_ui.chat_pane.approval_groups().len(), 1);
            h.update(|s, _| {
                let effects = s.bots_ui.chat_pane.handle_action(BotChatPaneAction::AnswerApproval {
                    wait_id: "grp-d1".to_owned(),
                    decision: "deny".to_owned(),
                    scope: None,
                });
                assert_eq!(effects.len(), 2);
                crate::bots::ui::run_effects(s, effects);
            });
            let (rd1, rd2) = tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(d1, d2) })
                .await
                .expect("grouped deny must settle every wait");
            assert_eq!(rd1.expect("d1").answer, BotApprovalAnswer::Deny);
            assert_eq!(rd2.expect("d2").answer, BotApprovalAnswer::Deny);
            assert!(runtime.approvals.pending(Some(&bot.id)).is_empty());

            // 3. IPC bots:approve settles pending waits and refuses duplicate answers cleanly.
            let ipc_w1 = runtime.approvals.request(make_req("ipc-w1", "i1", "args-c", None));
            let ipc_w2 = runtime.approvals.request(make_req("ipc-w2", "i2", "args-c", None));
            for wait_id in ["ipc-w1", "ipc-w2"] {
                let res = handlers
                    .invoke("bots:approve", owner.clone(), json!({ "waitId": wait_id, "decision": "allow" }))
                    .await
                    .expect("bots:approve");
                assert_eq!(res.get("decided").and_then(Value::as_bool), Some(true));
            }
            let dup = handlers
                .invoke("bots:approve", owner, json!({ "waitId": "ipc-w1", "decision": "deny" }))
                .await
                .expect("duplicate bots:approve");
            assert_eq!(dup.get("decided").and_then(Value::as_bool), Some(false));
            let (ri1, ri2) = tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(ipc_w1, ipc_w2) })
                .await
                .expect("IPC approved waits must settle");
            assert_eq!(ri1.expect("ipc w1").answer, BotApprovalAnswer::Allow);
            assert_eq!(ri2.expect("ipc w2").answer, BotApprovalAnswer::Allow);
        });
    }
}
