//! Desktop Bots routine events, connector watches, Composio Calendar and iMCP Mail probing, Bot
//! routine notes/notifications/recovery, wake-ups, and running Bot routines (Wave H2K).
//!
//! Everything here is the production wiring behind the `aiden-bot-routine-events` and
//! `aiden-bots` routine modules:
//! - A real `EventEmitPort` (`DesktopRoutineEventDispatcher`) built on `BotRoutineEventDispatcher`.
//! - Real Composio Calendar + iMCP Mail connector watch hosts (discovery, authorization, reads),
//!   the trusted Calendar transport installer, and explicit foreground source inspection.
//! - The explicit Settings Composio metadata probe and Calendar read check (`mcp_inspect_composio_watch`).
//! - Real Bot routine execution, notes, wake-ups, notifications, recovery, catch-up and the webhook
//!   handlers mounted on the desktop scheduler.
//!
//! The host is started from `hosts/scheduled.rs::load_scheduled_settings` when the app starts, and
//! exposes clean ports for `bots/handlers.rs` and `bots/remote.rs`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use aiden_analytics::feature_reports::report_bot_routine_ran;
use aiden_bot_handlers::bot_event_routines::BotEventRoutineHostPort;
use aiden_bot_routine_events::after_run::{EventRoutineAfterRunPorts, event_routine_after_run};
use aiden_bot_routine_events::composio_calendar_host::{ComposioCalendarHostPorts, create_composio_calendar_host};
use aiden_bot_routine_events::composio_settings_calendar_check::{
    SettingsCalendarReadCheckPorts, create_composio_settings_calendar_read_check, save_composio_calendar_read_check,
};
use aiden_bot_routine_events::composio_settings_inspection::{
    SettingsInspectionPorts, create_composio_settings_inspection, save_composio_settings_inspection,
};
use aiden_bot_routine_events::composio_source_inspection::{
    BotConnectorMcpClientPort, ClientAction, ClientOutput, ComposioSourceInspectionPorts, HostResult,
    create_composio_source_inspection,
};
use aiden_bot_routine_events::connector_service::ConnectorWatchReading;
use aiden_bot_routine_events::connector_service::{
    BotConnectorWatchService, BotConnectorWatchServicePorts, ConnectorDiscoveryOutput,
    create_bot_connector_watch_service,
};
use aiden_bot_routine_events::connector_source_admission::BotRuntimeAuthorityAdmission as TaskAdmission;
use aiden_bot_routine_events::connector_source_admission::{
    BotConnectorSourceAdmission, ConnectorSourceAdmissionPorts, composio_source_connection,
    create_connector_source_admission, imcp_source_connection,
};
use aiden_bot_routine_events::connector_types::{
    BotConnectorWatchBinding, BotConnectorWatchError, ComposioCalendarWatchBinding, ImcpMailWatchBinding,
};
use aiden_bot_routine_events::connector_watch_composio_probe::ComposioWatchProbeResult;
use aiden_bot_routine_events::dispatcher::{
    BotRoutineEvent, BotRoutineEventDispatcher, BotRoutineEventDispatcherDependencies, BotRoutineEventOutcome,
    DispatchedRunEvent, EventEmitPort, RunGrant, TimerHandle, create_bot_routine_event_dispatcher,
};
use aiden_bot_routine_events::folder_watch::{
    BotFolderWatchDependencies, BotFolderWatches, FolderWatchHandle, create_bot_folder_watches,
};
use aiden_bot_routine_events::foreground_composio_settings_client::{
    ForegroundClientAction, ForegroundComposioSettingsClientInput, with_foreground_composio_settings_client_core,
};
use aiden_bot_routine_events::imcp_mail_host::{ImcpMailHostPorts, create_imcp_mail_host};
use aiden_bot_routine_events::runner::{
    BotEventRunner, BotEventRunnerDependencies, EventExecutorRunOptions, create_bot_event_runner,
    create_event_model_ownership_ports, event_routine_task,
};
use aiden_bot_routine_events::runtime_scope::{
    BotConnectorExecutionRestriction, CheckFn, ForegroundLifetime, bot_connector_execution_restriction, check_ok,
};
use aiden_bot_routine_events::store::{BotEventRoutine, BotEventRoutineStore};
use aiden_bot_routine_events::url_watch_authority::{
    BotUrlWatchAuthority, CapabilityUrlWatchPersistence, create_bot_url_watch_authority,
};
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture, sha256_bytes};
use aiden_bot_routine_events::watch::{BotWatchDependencies, BotWatches, create_bot_watches};
use aiden_bot_routine_events::watch_sources::{
    BotWatchCheck, BotWatchScriptGrant, check_bot_watch_source, public_only_watch_fetch,
};
use aiden_bot_routine_events::webhook::{
    BotWebhookHandler, BotWebhookRequest, BotWebhookResponse, create_bot_webhook_handler,
};
use aiden_bot_runtime::bot_routine_sessions::{routine_state_of, stopped_with_run};
use aiden_bot_runtime::bot_session_service::{
    BotReplyOutcome, BotSendInput, BotSessionFailure, BotSessionState as RuntimeSessionState,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bots::bot_store::BotStore;
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::store::BotCapabilityStore;
use aiden_bots::delivery::{BotDeliveryInput, BotDeliveryLog, BotDeliveryOutcome, BotDeliveryRoutineTask};
use aiden_bots::health::BotHealthTrigger;
use aiden_bots::issues::{BotIssueRaise, BotIssueResolution, resolve_deleted_routine_issues};
use aiden_bots::lessons::{BotLessonScope, BotLessonStatus, render_routine_lessons};
use aiden_bots::open_work::issue_bot_routine_input_origin;
use aiden_bots::routine_models::{BotRoutineClaimInput, BotRoutineModelService};
use aiden_bots::routine_notes::BotRoutineNotesStore;
use aiden_bots::routine_notifications::{BotNotificationFeed, BotNotificationFeedDeps, BotNotificationFeedOptions};
use aiden_bots::routine_recovery::{
    AddRoutineRetryInput, BotRoutineRecovery, BotRoutineRecoveryDeps, RecoveryRunTrigger, RecoveryScheduledRun,
    RecoveryScheduledTask, RoutineClaimCheck,
};
use aiden_bots::runtime_authority::BotRuntimeAuthorityAdmission;
use aiden_bots::scheduled_routines::{
    BotRoutineCatchUp, BotRoutineCatchUpTrigger, BotRoutineDeliveryInput, BotRoutineExecutionClaimInput,
    BotRoutineExecutor, BotRoutineExecutorDeps, BotRoutineExecutorPorts, BotRoutineFiled, BotRoutineHookEvent,
    BotRoutineReport, BotRoutineRunOptions, BotRoutineSendError, BotRoutineSendRequest,
    BotRoutineSendResult as RoutineSendResult, BotRoutineSent, BotRoutineService, BotRoutineServiceDeps,
    BotRoutineSession, BotRoutineSubmissionOutcome, BotSessionState as RoutineSessionState, PendingFireReplays,
    PendingRoutineFire, ScheduleServiceCore, ScheduleServiceCoreDeps, ScheduleStore as BotScheduleStore, ScheduledRun,
    ScheduledRunTrigger, ScheduledTask,
};
use aiden_bots::wake_ups::{BotWakeUpDependencies, BotWakeUps, WakeUpToolOutput, execute_wake_up_tool};
use aiden_chat_orchestration::mcp::controls::McpSecretStore;
use aiden_core::{Clock, EnvSnapshot};
use aiden_feature_settings::mcp::McpWatchInspectResult;
use aiden_json::Value as JsonValue;
use aiden_mcp::config_lease::McpConfigurationLeaseRegistry;
use aiden_mcp::connection::GenerationBoundConnectionAttempts;
use aiden_mcp::credentials::resolve_mcp_connection_credentials;
use aiden_mcp::exposure::{is_mcp_tool_hidden, mcp_server_offers_tools};
use aiden_mcp::inventory::{
    McpToolCallParams, McpToolInventoryLimits, call_mcp_tool, list_mcp_tool_inventory, list_mcp_tool_page,
};
use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server};
use aiden_mcp::rpc::{CallOptions, McpClient, McpError};
use aiden_mcp::secret_groups::McpServerSecretScope;
use aiden_mcp::server::McpServer;
use aiden_remote_host::HostError;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::bots::session::{NotificationOptions, RoutineNotificationsPort};
use aiden_remote_server::bots::webhooks::{
    BotRoutineWebhook, BotRoutineWebhookCall, TaskTriggerAdmission, TaskTriggerDelivery, TaskTriggerWebhook,
};
use aiden_schedule::server_requests::ask_servers;
use aiden_schedule::triggers_runtime::ScheduledTaskTriggers;
use async_trait::async_trait;

use crate::app::{App, UiSender};
use crate::bots::connector_sources::{
    RetainConnector, SourceSelectionIds, issue_kind, retain_connector, source_selection_ids,
};
use crate::bots::connector_transport::{DesktopCredentialDeps, build_mcp_transport};
use crate::bots::execution_port::DESKTOP_AUDIENCE_ID;
use crate::bots::panel::BotPanelPart;
use crate::bots::runtime::DesktopBotRuntime;
use crate::quit::LateSlot;

mod session_port;
pub use session_port::{DesktopBotSessionPort, DesktopRoutineSessionPort};

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `future` to completion on the app's own tokio runtime, off any runtime worker.
fn run_on_handle<T>(handle: &tokio::runtime::Handle, future: impl std::future::Future<Output = T> + Send) -> T
where
    T: Send + 'static,
{
    let handle = handle.clone();
    std::thread::scope(|scope| {
        scope
            .spawn(move || handle.block_on(future))
            .join()
            .unwrap_or_else(|_| panic!("the desktop Bot routine worker stopped unexpectedly"))
    })
}

fn app_handle(app: &App) -> Option<tokio::runtime::Handle> {
    app.scheduled.runtime_handle.clone().or_else(|| tokio::runtime::Handle::try_current().ok())
}

// ---------------------------------------------------------------------------
// Real MCP clients for the foreground Composio probe and connector watch hosts
// ---------------------------------------------------------------------------

/// Opens one disposable real MCP client to `server` (never the network except the configured
/// endpoint; tests drive it against a loopback MCP server).
async fn open_mcp_client(
    server: &McpServer,
    signal: &AbortSignal,
    secrets: &Option<Arc<dyn McpSecretStore>>,
    approvals: &Option<Arc<aiden_mcp::approvals::McpStdioApprovalStore>>,
    environment: &EnvSnapshot,
    scope: &McpServerSecretScope,
) -> Result<(Arc<McpClient>, String), String> {
    let signal = signal.clone();
    let deps = DesktopCredentialDeps {
        secrets: secrets.clone(),
        approvals: approvals.clone(),
        is_current: {
            let signal = signal.clone();
            Arc::new(move || !signal.is_aborted())
        },
    };
    let resolved = resolve_mcp_connection_credentials(server, &deps).await?;
    scope.replace(&resolved)?;
    let abort = signal.for_mcp();
    let current = {
        let signal = signal.clone();
        Arc::new(move || !signal.is_aborted())
    };
    let transport = build_mcp_transport(&resolved, environment, current)?;
    let client = Arc::new(McpClient::new("aiden-desktop-bot-routines", "0.5.0"));
    client.connect(transport).await.map_err(|error| error.message().to_owned())?;
    if signal.is_aborted() {
        client.close().await.ok();
        return Err("This operation was aborted".to_owned());
    }
    drop(abort);
    let fingerprint = connection_fingerprint(&resolved);
    Ok((client, fingerprint))
}

/// Deterministic current-connection fingerprint: the resolved connection snapshot (credentials
/// included, hashed) plus its tool endpoint identity.
fn connection_fingerprint(resolved: &McpServer) -> String {
    let snapshot = aiden_mcp::credentials::mcp_credential_connection_snapshot(resolved);
    let text = aiden_json::to_string(&snapshot);
    sha256_bytes(format!("bot-connector-connection-v1\n{text}").as_bytes())
}

/// One real live client wrapped as the connector watch client port.
struct DesktopMcpClientPort {
    client: Arc<McpClient>,
    signal: AbortSignal,
    fingerprint: String,
    assert_current: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    close_runtime: Option<tokio::runtime::Handle>,
}

impl Drop for DesktopMcpClientPort {
    fn drop(&mut self) {
        let Some(runtime) = self.close_runtime.clone() else { return };
        let client = Arc::clone(&self.client);
        drop(runtime.spawn(async move {
            client.close().await.ok();
        }));
    }
}

impl DesktopMcpClientPort {
    fn check(&self) -> Result<(), String> {
        self.signal.check()?;
        if self.client.is_closed() {
            return Err("The approved connector session ended.".to_owned());
        }
        (self.assert_current)()
    }
}

fn mcp_call_options(signal: &AbortSignal, abort: &aiden_mcp::rpc::AbortSignal, timeout_ms: u64) -> CallOptions {
    CallOptions {
        timeout_ms: Some(timeout_ms),
        signal: Some(abort.clone()),
        on_progress: None,
        before_send: Some({
            let signal = signal.clone();
            Arc::new(move || signal.check().map_err(McpError::io))
        }),
    }
}

#[async_trait]
impl BotConnectorMcpClientPort for DesktopMcpClientPort {
    fn assert_current(&self) -> Result<(), String> {
        self.check()
    }

    fn connection_fingerprint(&self) -> Option<String> {
        Some(self.fingerprint.clone())
    }

    fn attest_connection_fingerprint(&self, _fingerprint: &str) {}

    async fn list(
        &self,
        limits: Option<McpToolInventoryLimits>,
    ) -> Result<Vec<aiden_bots::mcp_inventory::BotMcpRemoteTool>, String> {
        self.check()?;
        let abort = self.signal.for_mcp();
        let client = Arc::clone(&self.client);
        let list_signal = abort.signal.clone();
        let assert_current = {
            let current = self.assert_current.clone();
            let signal = self.signal.clone();
            let client = Arc::clone(&self.client);
            Arc::new(move || -> Result<(), McpError> {
                signal.check().map_err(McpError::io)?;
                if client.is_closed() {
                    return Err(McpError::io("The approved connector session ended."));
                }
                current().map_err(McpError::io)
            })
        };
        let list_page_client = Arc::clone(&client);
        let tools = list_mcp_tool_inventory(aiden_mcp::inventory::McpToolInventoryOptions {
            list_page: Arc::new(move |cursor, _page_signal| {
                let client = Arc::clone(&list_page_client);
                let list_signal = list_signal.clone();
                Box::pin(async move {
                    let options = CallOptions {
                        timeout_ms: Some(15_000),
                        signal: Some(list_signal.clone()),
                        on_progress: None,
                        before_send: None,
                    };
                    list_mcp_tool_page(client.as_ref(), cursor, options, None, None).await
                })
            }),
            signal: Some(abort.signal.clone()),
            assert_current,
            limits,
        })
        .await
        .map_err(|error| error.message().to_owned())?;
        tools
            .into_iter()
            .map(|tool| {
                aiden_json::from_value::<aiden_bots::mcp_inventory::BotMcpRemoteTool>(tool).map_err(|e| e.to_string())
            })
            .collect()
    }

    async fn call(&self, name: &str, args: JsonValue) -> Result<JsonValue, String> {
        self.check()?;
        let abort = self.signal.for_mcp();
        let options = mcp_call_options(&self.signal, &abort.signal, 15_000);
        let result = call_mcp_tool(
            self.client.as_ref(),
            McpToolCallParams { name: name.to_owned(), arguments: Some(args) },
            options,
        )
        .await
        .map_err(|error| error.message().to_owned())?;
        self.check()?;
        Ok(result.to_value())
    }
}

// ---------------------------------------------------------------------------
// Explicit Settings Composio metadata / Calendar read probe
// ---------------------------------------------------------------------------

/// The two placeholder answers the old unwired runtime returned when no e2e inspector was set.
const COMPOSIO_PROBE_STUB_MESSAGES: [&str; 2] = [
    "Composio’s watch schema information is unavailable. Review its existing setup on this computer and try again.",
    "Calendar's exact-account reads could not be verified.",
];

/// Whether a message from `DesktopBotRuntime::inspect_composio_watch` is the old "not wired"
/// placeholder rather than an injected test inspector's real answer.
pub(crate) fn is_unwired_composio_probe_answer(message: &str) -> bool {
    COMPOSIO_PROBE_STUB_MESSAGES.contains(&message)
}

/// Test seam for the foreground Settings probe's client connection (production leaves it unset and
/// opens the real transport resolved from the saved server).
type ComposioProbeConnect = Arc<
    dyn Fn(
            Arc<McpClient>,
            McpServer,
            AbortSignal,
            Arc<dyn Fn() -> bool + Send + Sync>,
        ) -> BoxFuture<'static, Result<(), String>>
        + Send
        + Sync,
>;

/// Everything the explicit Settings Composio probe needs.
#[derive(Clone)]
pub struct ComposioProbeDeps {
    pub profile_dir: String,
    pub configured: Arc<dyn Fn() -> Option<McpServer> + Send + Sync>,
    pub secrets: Option<Arc<dyn McpSecretStore>>,
    pub approvals: Option<Arc<aiden_mcp::approvals::McpStdioApprovalStore>>,
    pub environment: EnvSnapshot,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub connect_override: Option<ComposioProbeConnect>,
}

type DesktopSettingsClientRunner = Arc<
    dyn Fn(
            McpServer,
            AbortSignal,
            ForegroundClientAction,
        ) -> BoxFuture<'static, Result<Box<dyn std::any::Any + Send>, String>>
        + Send
        + Sync,
>;

fn build_composio_with_client(deps: &ComposioProbeDeps) -> DesktopSettingsClientRunner {
    let configured = Arc::clone(&deps.configured);
    let secrets = deps.secrets.clone();
    let approvals = deps.approvals.clone();
    let environment = deps.environment.clone();
    let connect_override = deps.connect_override.clone();
    Arc::new(move |server, signal, action| {
        let configured = Arc::clone(&configured);
        let secrets = secrets.clone();
        let approvals = approvals.clone();
        let environment = environment.clone();
        let connect_override = connect_override.clone();
        Box::pin(async move {
            let leases = McpConfigurationLeaseRegistry::new();
            let lease = leases.acquire(&server.id)?;
            let server_id = server.id.clone();
            let attempts = Arc::new(GenerationBoundConnectionAttempts::<McpClient>::new());
            let configured_for_core = {
                let configured = Arc::clone(&configured);
                let server_id = server_id.clone();
                Arc::new(move || {
                    let configured = Arc::clone(&configured);
                    let server_id = server_id.clone();
                    Box::pin(async move {
                        let found = (configured)().filter(|saved| saved.id == server_id);
                        Ok(found)
                    }) as BoxFuture<'static, Result<Option<McpServer>, String>>
                })
            };
            let secrets_for_resolve = secrets.clone();
            let approvals_for_resolve = approvals.clone();
            let environment_for_connect = environment.clone();
            let connect_override_for_core = connect_override.clone();
            // This probe's runtime secrets, removed when it ends.
            let scope = Arc::new(McpServerSecretScope::open(&server.id));
            with_foreground_composio_settings_client_core(ForegroundComposioSettingsClientInput {
                server,
                signal,
                lease,
                attempts,
                configured: configured_for_core,
                create: Box::new(|| McpClient::new("aiden-desktop-composio-settings", "0.5.0")),
                resolve_auth: Arc::new(move |saved, is_current| {
                    let secrets = secrets_for_resolve.clone();
                    let approvals = approvals_for_resolve.clone();
                    Box::pin(async move {
                        let deps =
                            DesktopCredentialDeps { secrets, approvals, is_current: Arc::new(move || is_current()) };
                        resolve_mcp_connection_credentials(&saved, &deps).await
                    })
                }),
                connect: Arc::new(move |client, resolved, _signal, is_current| {
                    let environment = environment_for_connect.clone();
                    let override_connect = connect_override_for_core.clone();
                    let scope = Arc::clone(&scope);
                    Box::pin(async move {
                        if let Some(connect) = override_connect {
                            return connect(client, resolved, _signal, is_current).await;
                        }
                        scope.replace(&resolved)?;
                        let transport = build_mcp_transport(&resolved, &environment, is_current)?;
                        client.connect(transport).await.map_err(|error| error.message().to_owned())
                    })
                }),
                close: Arc::new(|client: Arc<McpClient>| {
                    Box::pin(async move {
                        client.close().await.ok();
                    })
                }),
                operation: action,
            })
            .await
        })
    })
}

/// Run the real foreground Composio settings probe (`calendar_read = false` metadata check or
/// `calendar_read = true` Calendar read check). Returns the public message the Settings drawer shows.
pub async fn run_composio_probe_async(deps: ComposioProbeDeps, calendar_read: bool) -> Result<String, String> {
    let with_client = build_composio_with_client(&deps);
    let configured = Arc::clone(&deps.configured);
    let now = Arc::clone(&deps.now);
    let lifetime = ForegroundLifetime::new(AbortSignal::new(), check_ok());
    if calendar_read {
        let profile_dir = deps.profile_dir.clone();
        let check = create_composio_settings_calendar_read_check(SettingsCalendarReadCheckPorts {
            configured: Arc::new(move || {
                let configured = Arc::clone(&configured);
                Box::pin(async move { Ok((configured)()) })
            }),
            with_client,
            publish: Arc::new(move |result, current| {
                let profile_dir = profile_dir.clone();
                Box::pin(async move {
                    save_composio_calendar_read_check(&profile_dir, &result, &current)
                        .await
                        .map_err(|error| error.to_string())
                })
            }),
            now: Some(now),
            timeout_ms: None,
        });
        Ok(check.run(lifetime).await?.message)
    } else {
        let profile_dir = deps.profile_dir.clone();
        let inspect = create_composio_settings_inspection(SettingsInspectionPorts {
            configured: Arc::new(move || {
                let configured = Arc::clone(&configured);
                Box::pin(async move { Ok((configured)()) })
            }),
            with_client,
            publish: Arc::new(move |result, current| {
                let profile_dir = profile_dir.clone();
                Box::pin(async move {
                    save_composio_settings_inspection(&profile_dir, &result, &current)
                        .await
                        .map_err(|error| error.to_string())
                })
            }),
            now: Some(now),
            timeout_ms: None,
        });
        Ok(inspect.run(lifetime).await?.message)
    }
}

/// The Settings probe behind `SettingsHost::mcp_inspect_composio_watch`, to be run off the UI thread:
/// it asks the person's own Composio server, which may take as long as it likes to answer.
pub fn composio_watch_check(
    app: &App,
    configured: Option<McpServer>,
    calendar_read: bool,
) -> impl FnOnce() -> Result<McpWatchInspectResult, String> + Send + use<> {
    let clock = Arc::clone(&app.env.clock);
    let preferred_id = configured.as_ref().map(|server| server.id.clone());
    let mcp = Arc::clone(&app.services.mcp);
    let configured_fn = Arc::new(move || {
        let servers = mcp.configured_servers();
        match &preferred_id {
            Some(id) => servers.into_iter().find(|server| server.id == *id),
            None => servers
                .into_iter()
                .find(|server| server.preset_id.as_deref() == Some("composio") || server.id == "composio"),
        }
    });
    let deps = ComposioProbeDeps {
        profile_dir: app.paths.user_data.to_string_lossy().into_owned(),
        configured: configured_fn,
        secrets: Some(crate::hosts::mcp_controls::mcp_secret_store(app)),
        approvals: Some(Arc::clone(app.services.mcp.approvals())),
        environment: app.env.env_snapshot.clone(),
        now: Arc::new(move || clock.now_ms()),
        connect_override: None,
    };
    let handle = app_handle(app);
    move || {
        let probe = run_composio_probe_async(deps, calendar_read);
        let message = match handle {
            Some(handle) => handle.block_on(probe),
            None => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?
                .block_on(probe),
        };
        message.map(|message| McpWatchInspectResult { message })
    }
}

// ---------------------------------------------------------------------------
// Bot session port used by routine execution
// ---------------------------------------------------------------------------

fn routine_session_state_kind(state: &RuntimeSessionState) -> &'static str {
    match state {
        RuntimeSessionState::Idle => "idle",
        RuntimeSessionState::Running { .. } => "running",
        RuntimeSessionState::Interrupted { .. } => "interrupted",
        RuntimeSessionState::Paused { .. } => "paused",
        RuntimeSessionState::NeedsModel => "needs_model",
        RuntimeSessionState::ModelError { .. } => "model_error",
    }
}

pub type HomePathFn = Arc<dyn Fn(&str) -> Result<PathBuf, String> + Send + Sync>;
pub type CanonicalChatFn = Arc<dyn Fn(&str) -> BoxFuture<'static, Result<Option<String>, String>> + Send + Sync>;
pub type ShellAuthorizeFn = Arc<dyn Fn(&str) -> BoxFuture<'static, Result<BotWatchScriptGrant, String>> + Send + Sync>;
pub type ResolveIssueFn = Arc<dyn Fn(&str, &str, BotIssueResolution) -> Result<bool, String> + Send + Sync>;
pub type WithBotMutationFn =
    Arc<dyn Fn(String, BoxFuture<'static, ()>) -> BoxFuture<'static, HostResult<()>> + Send + Sync>;

std::thread_local! {
    static BLOCKING_CONNECTOR_RESTRICTION: std::cell::RefCell<Option<BotConnectorExecutionRestriction>> =
        const { std::cell::RefCell::new(None) };
}

fn with_blocking_connector_restriction<T>(
    restriction: Option<BotConnectorExecutionRestriction>,
    run: impl FnOnce() -> T,
) -> T {
    struct Reset(Option<BotConnectorExecutionRestriction>);
    impl Drop for Reset {
        fn drop(&mut self) {
            BLOCKING_CONNECTOR_RESTRICTION.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let previous = BLOCKING_CONNECTOR_RESTRICTION.with(|slot| slot.replace(restriction));
    let _reset = Reset(previous);
    run()
}

fn connector_restriction_json(restriction: &BotConnectorExecutionRestriction) -> Option<serde_json::Value> {
    let mut map = serde_json::Map::new();
    map.insert("routineId".to_owned(), serde_json::Value::String(restriction.routine_id.clone()));
    map.insert("revision".to_owned(), serde_json::Value::from(restriction.revision));
    map.insert("binding".to_owned(), serde_json::to_value(&restriction.binding).ok()?);
    if let Some(condition) = &restriction.condition {
        map.insert("condition".to_owned(), serde_json::to_value(condition).ok()?);
    }
    Some(serde_json::Value::Object(map))
}

fn active_connector_restriction() -> Option<BotConnectorExecutionRestriction> {
    BLOCKING_CONNECTOR_RESTRICTION.with(|slot| slot.borrow().clone()).or_else(bot_connector_execution_restriction)
}

fn routine_send_error(error: BotSessionFailure) -> BotRoutineSendError {
    BotRoutineSendError {
        message: error.message,
        reason: error.reason.map(|reason| reason.as_str().to_owned()),
        authority: error.authority,
    }
}

/// The real sync [`BotRoutineExecutorPorts`] for desktop Bot routines.
pub struct DesktopRoutineExecutorPorts {
    handle: tokio::runtime::Handle,
    sessions: Arc<dyn DesktopRoutineSessionPort>,
    bot_store: Arc<BotStore>,
    notes: BotRoutineNotesStore,
    routine_models: Option<Arc<BotRoutineModelService>>,
    home_path: HomePathFn,
    bots: Option<Arc<DesktopBotRuntime>>,
}

impl DesktopRoutineExecutorPorts {
    pub fn new(
        handle: tokio::runtime::Handle,
        sessions: Arc<dyn DesktopRoutineSessionPort>,
        bot_store: Arc<BotStore>,
        notes: BotRoutineNotesStore,
        routine_models: Option<Arc<BotRoutineModelService>>,
        home_path: HomePathFn,
        bots: Option<Arc<DesktopBotRuntime>>,
    ) -> Self {
        Self { handle, sessions, bot_store, notes, routine_models, home_path, bots }
    }
}

impl BotRoutineExecutorPorts for DesktopRoutineExecutorPorts {
    fn state(&self, session: BotRoutineSession<'_>) -> Result<RoutineSessionState, String> {
        let (sessions, slot) = (Arc::clone(&self.sessions), SessionSlot::from(session));
        run_on_handle(&self.handle, async move { sessions.routine_state(&slot).await }).map(routine_state_of)
    }

    fn submission_for_request(
        &self,
        session: BotRoutineSession<'_>,
        request_id: &str,
    ) -> Result<Option<String>, String> {
        let sessions = Arc::clone(&self.sessions);
        let (slot, request_id) = (SessionSlot::from(session), request_id.to_owned());
        run_on_handle(&self.handle, async move { sessions.submission_for_request(&slot, &request_id).await })
    }

    fn filed_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String> {
        let sessions = Arc::clone(&self.sessions);
        let (bot_id, request_id) = (bot_id.to_owned(), request_id.to_owned());
        run_on_handle(&self.handle, async move { sessions.filed_routine_request(&bot_id, &request_id).await })
    }

    fn send(&self, bot_id: &str, request: BotRoutineSendRequest, signal: &BotAbortSignal) -> BotRoutineSent {
        let sessions = Arc::clone(&self.sessions);
        let (bot_id_owned, run) = (bot_id.to_owned(), signal.clone());
        let mut input = BotSendInput::new(request.text);
        input.request_id = Some(request.request_id);
        input.if_not_interrupted = request.if_not_interrupted;
        input.routine_label = request.label;
        input.routine_id = request.routine_id;
        input.routine_origin = request.routine_origin.map(|origin| {
            issue_bot_routine_input_origin(aiden_bots::open_work::BotRoutineInputOrigin {
                version: u32::from(origin.version),
                bot_id: origin.bot_id,
                routine_id: origin.routine_id,
                run_id: origin.run_id,
                kind: origin.kind,
                model_authored_prompt: origin.model_authored_prompt,
            })
        });
        let result = run_on_handle(&self.handle, async move {
            let send = |stop| sessions.try_send(&bot_id_owned, BotSendInput { stop: Some(stop), ..input });
            stopped_with_run(&run, send).await
        });
        result
            .map(|sent| RoutineSendResult { submission_id: sent.submission_id, deduped: sent.deduped })
            .map_err(routine_send_error)
    }

    fn await_reply(
        &self,
        session: BotRoutineSession<'_>,
        submission_id: &str,
        signal: &BotAbortSignal,
    ) -> Result<BotRoutineSubmissionOutcome, String> {
        let sessions = Arc::clone(&self.sessions);
        let bot_signal = BotSignal::new();
        let abort_target = bot_signal.clone();
        let wait_signal = signal.clone();
        let (slot, submission_id) = (SessionSlot::from(session), submission_id.to_owned());
        let outcome = run_on_handle(&self.handle, async move {
            let wait = sessions.reply_outcome(&slot, &submission_id, bot_signal.clone());
            tokio::pin!(wait);
            let mut tick = tokio::time::interval(Duration::from_millis(25));
            loop {
                tokio::select! {
                    result = &mut wait => return result,
                    _ = tick.tick() => {
                        if wait_signal.aborted() {
                            abort_target.abort(wait_signal.reason());
                        }
                    }
                }
            }
        });
        match outcome {
            Ok(BotReplyOutcome::Completed { text }) => Ok(BotRoutineSubmissionOutcome::Completed { text }),
            Ok(BotReplyOutcome::Failed { error, reason, detail }) => {
                Ok(BotRoutineSubmissionOutcome::Failed { error, reason, detail })
            }
            Ok(BotReplyOutcome::Interrupted { settled }) => Ok(BotRoutineSubmissionOutcome::Interrupted { settled }),
            Err(error) => Err(error),
        }
    }

    fn mark_silent(&self, session: BotRoutineSession<'_>, submission_id: &str) -> Result<(), String> {
        let sessions = Arc::clone(&self.sessions);
        let (slot, submission_id) = (SessionSlot::from(session), submission_id.to_owned());
        run_on_handle(&self.handle, async move { sessions.mark_silent(&slot, &submission_id).await })
    }

    fn append_routine_report(&self, bot_id: &str, report: BotRoutineReport) -> Result<(), String> {
        let (sessions, bot_id) = (Arc::clone(&self.sessions), bot_id.to_owned());
        run_on_handle(&self.handle, async move { sessions.append_routine_report(&bot_id, report).await })
    }

    fn prepare_execution(
        &self,
        session: BotRoutineSession<'_>,
        signal: &BotAbortSignal,
    ) -> Result<(), BotRoutineSendError> {
        // Nothing is started for a Bot that takes no routines now.
        if matches!(
            self.state(session),
            Ok(RoutineSessionState::Paused { .. } | RoutineSessionState::Interrupted { .. })
        ) {
            return Ok(());
        }
        let connector = active_connector_restriction().map(|restriction| restriction.binding.server_id);
        let (sessions, slot, run) = (Arc::clone(&self.sessions), SessionSlot::from(session), signal.clone());
        let prepared = run_on_handle(&self.handle, async move {
            stopped_with_run(&run, |stop| sessions.prepare_claim(&slot, connector, stop)).await
        });
        prepared.map_err(routine_send_error)
    }

    fn claim_execution(&self, bot_id: &str, input: &BotRoutineExecutionClaimInput) -> Option<Result<String, String>> {
        let models = self.routine_models.as_ref()?;
        let restriction = active_connector_restriction();
        let claim = BotRoutineClaimInput {
            request_id: input.request_id.clone(),
            peer_origin: None,
            routine_origin: Some(input.routine_origin.clone()),
            connector_server_id: restriction.as_ref().map(|r| r.binding.server_id.clone()),
            connector_restriction: restriction.as_ref().and_then(connector_restriction_json),
            scheduled_for: input.routine_timing.scheduled_for,
            timezone: input.routine_timing.timezone.clone(),
            retry_of: input.retry_of.clone(),
            expected_choice_hash: None,
        };
        Some(models.claim(bot_id, &claim).map(|claim| claim.id).map_err(|error| error.to_string()))
    }

    fn routine_notes(&self, bot_id: &str, routine_id: &str) -> Result<String, String> {
        let notes = self.notes.render(bot_id, routine_id)?;
        // Notes, then the lessons the person kept for this routine.
        let lessons = match &self.bots {
            Some(bots) => {
                let scope = BotLessonScope::Routine { routine_id: routine_id.to_owned() };
                render_routine_lessons(&bots.services.lessons.list(
                    bot_id,
                    Some(&scope),
                    Some(BotLessonStatus::Active),
                )?)
            }
            None => String::new(),
        };
        Ok([notes, lessons].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n"))
    }

    fn open_waits(&self, bot_id: &str, routine_id: &str) -> Result<String, String> {
        let Some(bots) = &self.bots else { return Ok(String::new()) };
        let matching = bots.services.waits.matching_for_routine(bot_id, routine_id)?;
        Ok(aiden_bots::proactive::render_active_bot_waits(&matching))
    }

    fn consume_no_update(&self, session: BotRoutineSession<'_>, request_id: &str) -> bool {
        let tracked =
            |bots: &Arc<DesktopBotRuntime>| bots.services.no_update_tracker.consume(session.bot_id, request_id);
        let in_memory = self.bots.as_ref().is_some_and(tracked);
        let sessions = Arc::clone(&self.sessions);
        let (slot, request_id) = (SessionSlot::from(session), request_id.to_owned());
        let persisted =
            run_on_handle(&self.handle, async move { sessions.consume_routine_no_update(&slot, &request_id).await })
                .unwrap_or(false);
        in_memory || persisted
    }

    fn consume_stall(&self, session: BotRoutineSession<'_>, submission_id: &str) -> bool {
        let Some(stalls) = self.bots.as_ref().map(|bots| bots.services.run_stalls.clone()) else { return false };
        let (run, submission_id) = (SessionSlot::from(session).run_key(), submission_id.to_owned());
        run_on_handle(&self.handle, async move { stalls.consume(&run, &submission_id).await })
    }

    fn spending_stop(&self, _bot_id: &str, request_id: &str) -> Option<String> {
        self.bots.as_ref()?.spending_stops.reason(request_id)
    }

    fn check_claims(&self, session: BotRoutineSession<'_>) -> Option<RoutineClaimCheck> {
        let (bots, slot) = (Arc::clone(self.bots.as_ref()?), SessionSlot::from(session));
        run_on_handle(&self.handle, async move { bots.turn_claims(&slot).await })
    }

    fn wake_up_allowed(&self, bot_id: &str, generation: Option<&str>, signal: &BotAbortSignal) -> Result<bool, String> {
        if signal.aborted() {
            return Ok(false);
        }
        let expected = generation.unwrap_or("");
        let current = self.bot_store.wake_up_generation(bot_id).map_err(|error| error.to_string())?;
        Ok(current.as_deref() == Some(expected))
    }

    fn can_retry_routine_request(&self, bot_id: &str, request_id: &str) -> Result<bool, String> {
        let sessions = Arc::clone(&self.sessions);
        let (bot_id, request_id) = (bot_id.to_owned(), request_id.to_owned());
        Ok(run_on_handle(&self.handle, async move { sessions.can_retry_routine_request(&bot_id, &request_id).await }))
    }

    fn hook_cwd(&self, bot_id: &str) -> Option<String> {
        (self.home_path)(bot_id).ok().map(|path| path.to_string_lossy().into_owned())
    }
}

// ---------------------------------------------------------------------------
// Connector watch hosts (iMCP Mail + Composio Calendar) over real MCP clients
// ---------------------------------------------------------------------------

/// Opens a live client for one configured connector and runs `action` on its port. The desktop
/// implementation requires an already-open connection and opens a disposable real client; tests
/// point the same client port at a loopback MCP server.
pub type DesktopWithConnectorClient = Arc<
    dyn Fn(McpServer, AbortSignal, bool, ClientAction) -> BoxFuture<'static, HostResult<ClientOutput>> + Send + Sync,
>;

fn server_connection_snapshot(server: &McpServer) -> JsonValue {
    aiden_mcp::credentials::mcp_credential_connection_snapshot(server)
}

/// The production connector client opener: refuses when the person has not connected the server
/// in the foreground, otherwise resolves the saved credentials, connects a disposable real MCP
/// client and runs `action` under the live configuration check.
pub fn production_with_connector_client(
    configured_servers: Arc<dyn Fn() -> Vec<McpServer> + Send + Sync>,
    existing_connector: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    secrets: Option<Arc<dyn McpSecretStore>>,
    approvals: Option<Arc<aiden_mcp::approvals::McpStdioApprovalStore>>,
    environment: EnvSnapshot,
) -> DesktopWithConnectorClient {
    Arc::new(move |server, signal, _foreground, action| {
        let configured_servers = Arc::clone(&configured_servers);
        let existing_connector = Arc::clone(&existing_connector);
        let secrets = secrets.clone();
        let approvals = approvals.clone();
        let environment = environment.clone();
        Box::pin(async move {
            if !existing_connector(&server.id) {
                return Err(BotConnectorWatchError::unavailable(
                    "Connect this connector in Settings → Connectors first. Watches never open a new approval session.",
                ));
            }
            let expected = server_connection_snapshot(&server);
            let server_id = server.id.clone();
            let current_servers = Arc::clone(&configured_servers);
            let check_configured = Arc::new(move || {
                let found = (current_servers)().into_iter().find(|candidate| candidate.id == server_id);
                match found {
                    Some(candidate) if server_connection_snapshot(&candidate) == expected => Ok(()),
                    _ => Err("This connector's saved configuration changed.".to_owned()),
                }
            });
            // This connection's runtime secrets, removed when the operation ends.
            let scope = McpServerSecretScope::open(&server.id);
            let (client, fingerprint) = open_mcp_client(&server, &signal, &secrets, &approvals, &environment, &scope)
                .await
                .map_err(BotConnectorWatchError::unavailable)?;
            if let Err(error) = check_configured() {
                client.close().await.ok();
                return Err(BotConnectorWatchError::unavailable(error));
            }
            let port: Arc<dyn BotConnectorMcpClientPort> = Arc::new(DesktopMcpClientPort {
                client,
                signal: signal.clone(),
                fingerprint,
                assert_current: check_configured,
                close_runtime: tokio::runtime::Handle::try_current().ok(),
            });
            action(port).await
        })
    })
}

/// Real hosts built from the connector environment.
#[derive(Clone)]
struct DesktopConnectorEnvironment {
    profile_dir: PathBuf,
    clock: Arc<dyn Clock>,
    configured_servers: Arc<dyn Fn() -> Vec<McpServer> + Send + Sync>,
    existing_connector: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    with_client: DesktopWithConnectorClient,
    validate_presets: bool,
    supported: bool,
    mail_available: bool,
    capability_store: Arc<BotCapabilityStore>,
    canonical_chat: CanonicalChatFn,
    schedules_enabled: Arc<dyn Fn() -> BoxFuture<'static, Result<bool, String>> + Send + Sync>,
    source_selection_ids: Option<SourceSelectionIds>,
    is_paused: Arc<dyn Fn(String) -> BoxFuture<'static, Result<bool, String>> + Send + Sync>,
}

impl DesktopConnectorEnvironment {
    fn paused(&self, bot_id: String) -> BoxFuture<'static, HostResult<bool>> {
        let is_paused = Arc::clone(&self.is_paused);
        Box::pin(async move {
            let paused = is_paused(bot_id).await?;
            Ok(paused)
        })
    }

    fn trusted_mail_server(&self, server_id: String) -> HostResult<McpServer> {
        let Some(server) = (self.configured_servers)().into_iter().find(|candidate| candidate.id == server_id) else {
            return Err(BotConnectorWatchError::unavailable(
                "This connector changed or is off. Review it in Settings → Connectors.",
            ));
        };
        if !server.enabled
            || !mcp_server_offers_tools(Some(server.exposure))
            || server.preset_id.as_deref() != Some("imcp")
            || server.auth_provider.is_some()
        {
            return Err(BotConnectorWatchError::unavailable(
                "This connector changed or is off. Review it in Settings → Connectors.",
            ));
        }
        if self.validate_presets && assert_mcp_preset_server(&server, &McpPresetHost::current()).is_err() {
            return Err(BotConnectorWatchError::unavailable(
                "This connector launch configuration changed. Restore the trusted iMCP preset in Settings → Connectors.",
            ));
        }
        if !(self.existing_connector)(&server.id) {
            return Err(BotConnectorWatchError::unavailable(
                "Connect iMCP in Settings → Connectors first. Watches never open a new approval session.",
            ));
        }
        Ok(server)
    }

    fn trusted_calendar_server(&self, server_id: &str) -> HostResult<McpServer> {
        let Some(server) = (self.configured_servers)().into_iter().find(|candidate| candidate.id == server_id) else {
            return Err(BotConnectorWatchError::unavailable(
                "Review the saved Composio connection in Settings → Connectors.",
            ));
        };
        if !server.enabled || !mcp_server_offers_tools(Some(server.exposure)) || !server.hidden_tools.is_empty() {
            return Err(BotConnectorWatchError::unavailable(
                "Review the saved Composio connection in Settings → Connectors.",
            ));
        }
        if self.validate_presets && !aiden_composio::service_tool::is_composio_service_server(&server) {
            return Err(BotConnectorWatchError::unavailable("Restore the trusted Composio preset."));
        }
        if !(self.existing_connector)(&server.id) {
            return Err(BotConnectorWatchError::unavailable(
                "Connect Composio in the foreground first. Calendar watches never reconnect it.",
            ));
        }
        Ok(server)
    }

    fn admit(
        self: &Arc<Self>,
        bot_id: String,
        server_id: String,
    ) -> BoxFuture<'static, HostResult<BotConnectorSourceAdmission>> {
        let env = Arc::clone(self);
        Box::pin(async move {
            let ports = ConnectorSourceAdmissionPorts {
                store: Arc::clone(&env.capability_store),
                audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                canonical_chat: Arc::clone(&env.canonical_chat),
                schedules_enabled: Arc::clone(&env.schedules_enabled),
                source_selection_ids: env.source_selection_ids.clone(),
            };
            create_connector_source_admission(&bot_id, &server_id, &ports)
                .await
                .map_err(BotConnectorWatchError::unavailable)
        })
    }

    fn connection_fingerprint(raw: &Arc<dyn BotConnectorMcpClientPort>) -> HostResult<String> {
        raw.connection_fingerprint().ok_or_else(|| {
            BotConnectorWatchError::unavailable(
                "Find this source in the foreground to verify its current approved connection.",
            )
        })
    }
}

#[derive(Clone)]
struct DesktopImcpMailPorts {
    env: Arc<DesktopConnectorEnvironment>,
}

impl ImcpMailHostPorts for DesktopImcpMailPorts {
    fn server(&self, server_id: String) -> BoxFuture<'static, HostResult<McpServer>> {
        let env = Arc::clone(&self.env);
        Box::pin(async move { env.trusted_mail_server(server_id) })
    }

    fn admit(&self, bot_id: String, server_id: String) -> BoxFuture<'static, HostResult<BotConnectorSourceAdmission>> {
        self.env.admit(bot_id, server_id)
    }

    fn assert_connection(
        &self,
        held: BotConnectorSourceAdmission,
        _server: McpServer,
        raw: Arc<dyn BotConnectorMcpClientPort>,
        _foreground: bool,
    ) -> BoxFuture<'static, HostResult<()>> {
        Box::pin(async move {
            held.revalidate_before_effect().await.map_err(BotConnectorWatchError::unavailable)?;
            let fingerprint = DesktopConnectorEnvironment::connection_fingerprint(&raw)?;
            if let Some(selected) = &held.selected_connection
                && !selected.connection_fingerprint.is_empty()
                && selected.connection_fingerprint != fingerprint
            {
                return Err(BotConnectorWatchError::capability_denied(
                    "Allow this exact current connector in the Bot's Access settings.",
                ));
            }
            Ok(())
        })
    }

    fn connection(
        &self,
        held: BotConnectorSourceAdmission,
        server: McpServer,
        raw: Arc<dyn BotConnectorMcpClientPort>,
        metadata: Vec<aiden_bots::mcp_inventory::BotMcpRemoteTool>,
        _foreground: bool,
    ) -> BoxFuture<'static, HostResult<aiden_bots::runtime_authority::BotRuntimeConnectionAuthority>> {
        Box::pin(async move {
            let fingerprint = DesktopConnectorEnvironment::connection_fingerprint(&raw)?;
            let offered: Vec<_> = metadata
                .into_iter()
                .filter(|tool| !is_mcp_tool_hidden(Some(server.exposure), &server.hidden_tools, &tool.name))
                .collect();
            let grant = imcp_source_connection(&server.id, &fingerprint, &offered)
                .map_err(BotConnectorWatchError::capability_denied)?;
            if let Some(selected) = &held.selected_connection
                && selected != &grant
            {
                return Err(BotConnectorWatchError::capability_denied(
                    "This Mail connector's tools or access changed. Choose its source again.",
                ));
            }
            held.revalidate_before_effect().await.map_err(BotConnectorWatchError::unavailable)?;
            Ok(grant)
        })
    }

    fn with_client(
        &self,
        server: McpServer,
        signal: AbortSignal,
        action: ClientAction,
    ) -> BoxFuture<'static, HostResult<ClientOutput>> {
        (self.env.with_client)(server, signal, false, action)
    }

    fn is_paused(&self, bot_id: String) -> BoxFuture<'static, HostResult<bool>> {
        self.env.paused(bot_id)
    }
}

#[derive(Clone)]
struct DesktopCalendarPorts {
    env: Arc<DesktopConnectorEnvironment>,
}

impl ComposioCalendarHostPorts for DesktopCalendarPorts {
    fn transport(
        &self,
    ) -> Option<Arc<dyn aiden_bot_routine_events::composio_calendar_host_port::ComposioCalendarHostTransport>> {
        aiden_bot_routine_events::composio_calendar_host_port::composio_calendar_host_transport()
    }

    fn server(&self, server_id: String) -> BoxFuture<'static, HostResult<McpServer>> {
        let env = Arc::clone(&self.env);
        Box::pin(async move { env.trusted_calendar_server(&server_id) })
    }

    fn preflight(&self, _bot_id: String, server: McpServer, signal: AbortSignal) -> BoxFuture<'static, HostResult<()>> {
        let env = Arc::clone(&self.env);
        Box::pin(async move {
            signal.check()?;
            env.trusted_calendar_server(&server.id)?;
            let enabled = (env.schedules_enabled)().await?;
            if !enabled {
                return Err(BotConnectorWatchError::capability_denied(
                    "Enable Schedules before checking a Calendar source.",
                ));
            }
            signal.check()?;
            Ok(())
        })
    }

    fn admit(&self, bot_id: String, server_id: String) -> BoxFuture<'static, HostResult<BotConnectorSourceAdmission>> {
        self.env.admit(bot_id, server_id)
    }

    fn connection(
        &self,
        admission: BotConnectorSourceAdmission,
        server_id: String,
        raw: Arc<dyn BotConnectorMcpClientPort>,
        _foreground: bool,
    ) -> BoxFuture<'static, HostResult<aiden_bots::runtime_authority::BotRuntimeConnectionAuthority>> {
        Box::pin(async move {
            let fingerprint = DesktopConnectorEnvironment::connection_fingerprint(&raw)?;
            let grant = composio_source_connection(&server_id, &fingerprint)
                .map_err(BotConnectorWatchError::capability_denied)?;
            if let Some(selected) = &admission.selected_connection
                && selected != &grant
            {
                return Err(BotConnectorWatchError::capability_denied(
                    "Allow this exact current Composio connection in the Bot's Access settings.",
                ));
            }
            admission.revalidate_before_effect().await.map_err(BotConnectorWatchError::unavailable)?;
            Ok(grant)
        })
    }

    fn with_client(
        &self,
        server: McpServer,
        signal: AbortSignal,
        foreground: bool,
        action: ClientAction,
    ) -> BoxFuture<'static, HostResult<ClientOutput>> {
        (self.env.with_client)(server, signal, foreground, action)
    }

    fn is_paused(&self, bot_id: String) -> BoxFuture<'static, HostResult<bool>> {
        self.env.paused(bot_id)
    }

    fn now(&self) -> i64 {
        self.env.clock.now_ms()
    }
}

fn desktop_source_inspection_ports(env: Arc<DesktopConnectorEnvironment>) -> ComposioSourceInspectionPorts {
    let has_existing = {
        let env = Arc::clone(&env);
        Arc::new(move |server_id: &str| (env.existing_connector)(server_id))
    };
    let preflight = {
        let env = Arc::clone(&env);
        Arc::new(move |_bot_id: String, server: McpServer, signal: AbortSignal| {
            let env = Arc::clone(&env);
            Box::pin(async move {
                signal.check()?;
                env.trusted_calendar_server(&server.id)?;
                let enabled = (env.schedules_enabled)().await?;
                if !enabled {
                    return Err(BotConnectorWatchError::capability_denied(
                        "Enable Schedules before checking a Calendar source.",
                    ));
                }
                signal.check()?;
                Ok(())
            }) as BoxFuture<'static, HostResult<()>>
        })
    };
    let admit = {
        let env = Arc::clone(&env);
        Arc::new(move |bot_id: String, server_id: String| env.admit(bot_id, server_id))
    };
    let connection = Arc::new(
        move |held: BotConnectorSourceAdmission, server_id: String, raw: Arc<dyn BotConnectorMcpClientPort>| {
            Box::pin(async move {
                let fingerprint = DesktopConnectorEnvironment::connection_fingerprint(&raw)?;
                let grant = composio_source_connection(&server_id, &fingerprint)
                    .map_err(BotConnectorWatchError::capability_denied)?;
                if let Some(selected) = &held.selected_connection
                    && selected != &grant
                {
                    return Err(BotConnectorWatchError::capability_denied(
                        "Allow Composio once in this Bot's current Access settings.",
                    ));
                }
                Ok(grant)
            })
                as BoxFuture<'static, HostResult<aiden_bots::runtime_authority::BotRuntimeConnectionAuthority>>
        },
    );
    let with_client = {
        let env = Arc::clone(&env);
        Arc::new(move |server: McpServer, signal: AbortSignal, action: ClientAction| {
            (env.with_client)(server, signal, true, action)
        })
    };
    let publish = {
        let env = Arc::clone(&env);
        Arc::new(move |bot_id: String, result: ComposioWatchProbeResult, current: CheckFn| {
            let profile_dir = env.profile_dir.clone();
            Box::pin(async move {
                let directory = profile_dir.to_string_lossy().into_owned();
                aiden_bot_routine_events::composio_inspection_file::save_composio_watch_inspection(
                    &directory, &bot_id, &result, &current,
                )
                .await
                .map_err(|error| BotConnectorWatchError::unavailable(error.message))
            }) as BoxFuture<'static, HostResult<()>>
        })
    };
    let clock = Arc::clone(&env.clock);
    ComposioSourceInspectionPorts {
        has_existing_connector: has_existing,
        preflight,
        admit,
        connection,
        with_client,
        publish,
        now: Some(Arc::new(move || clock.now_ms())),
        timeout_ms: None,
    }
}

// ---------------------------------------------------------------------------
// Timers, folder watching and shared signals
// ---------------------------------------------------------------------------

type DesktopSetTimer = Arc<dyn Fn(Box<dyn FnOnce() + Send + 'static>, u64) -> TimerHandle + Send + Sync>;

fn desktop_set_timer(handle: &tokio::runtime::Handle) -> DesktopSetTimer {
    let handle = handle.clone();
    Arc::new(move |fire: Box<dyn FnOnce() + Send + 'static>, ms: u64| {
        let join = handle.spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            fire();
        });
        let abort = join.abort_handle();
        TimerHandle::new(move || abort.abort())
    })
}

fn snapshot_folder(folder: &Path) -> Result<HashMap<PathBuf, (u64, i128)>, String> {
    fn walk(dir: &Path, root: &Path, out: &mut HashMap<PathBuf, (u64, i128)>) -> Result<(), String> {
        let entries = std::fs::read_dir(dir).map_err(|error| error.to_string())?;
        for entry in entries {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if entry.file_name().to_string_lossy().starts_with(".aiden") {
                    continue;
                }
                walk(&path, root, out)?;
            } else if meta.is_file() {
                #[cfg(unix)]
                let mtime_ns: i128 = {
                    use std::os::unix::fs::MetadataExt as _;
                    i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec())
                };
                #[cfg(not(unix))]
                let mtime_ns: i128 = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |duration| i128::from(duration.as_nanos()));
                let _ = root;
                out.insert(path, (meta.len(), mtime_ns));
            }
        }
        Ok(())
    }
    let mut out = HashMap::new();
    if !folder.exists() {
        return Err("This folder does not exist.".to_owned());
    }
    walk(folder, folder, &mut out)?;
    Ok(out)
}

/// A real polling folder watcher (recursive, 1s cadence) used by file-change Bot routines.
fn spawn_folder_watcher(
    handle: &tokio::runtime::Handle,
    folder: PathBuf,
    listener: Arc<dyn Fn(Option<String>) + Send + Sync>,
    on_error: Arc<dyn Fn() + Send + Sync>,
) -> Result<FolderWatchHandle, String> {
    let initial = snapshot_folder(&folder)?;
    let join = handle.spawn(async move {
        let mut before = initial;
        loop {
            tokio::time::sleep(Duration::from_millis(1_000)).await;
            let scan_folder = folder.clone();
            let snapshot = match tokio::task::spawn_blocking(move || snapshot_folder(&scan_folder))
                .await
                .ok()
                .and_then(Result::ok)
            {
                Some(snapshot) => snapshot,
                None => {
                    on_error();
                    return;
                }
            };
            let mut changed: Vec<String> = Vec::new();
            for (path, stamp) in &snapshot {
                if before.get(path) != Some(stamp)
                    && let Ok(relative) = path.strip_prefix(&folder)
                {
                    changed.push(relative.to_string_lossy().into_owned());
                }
            }
            for path in before.keys() {
                if !snapshot.contains_key(path)
                    && let Ok(relative) = path.strip_prefix(&folder)
                {
                    changed.push(relative.to_string_lossy().into_owned());
                }
            }
            changed.sort();
            changed.dedup();
            before = snapshot;
            for path in changed {
                listener(Some(path));
            }
        }
    });
    let abort = join.abort_handle();
    Ok(FolderWatchHandle::new(move || abort.abort()))
}

// ---------------------------------------------------------------------------
// Desktop Bot event-routines host
// ---------------------------------------------------------------------------

struct HostSignals {
    rearm: Arc<tokio::sync::Notify>,
    on_changed: Arc<dyn Fn(&str) + Send + Sync>,
}

/// Everything needed to build the desktop Bot event-routines host. `from_app` builds the real
/// production wiring; tests build the same production pieces over temporary stores and a loopback
/// MCP server.
pub struct DesktopRoutineEventsDeps {
    pub profile_dir: PathBuf,
    pub clock: Arc<dyn Clock>,
    pub handle: tokio::runtime::Handle,
    pub bot_store: Arc<BotStore>,
    pub capability_store: Arc<BotCapabilityStore>,
    pub schedule_store: Arc<BotScheduleStore>,
    pub event_routines: BotEventRoutineStore,
    pub sessions: Arc<dyn DesktopRoutineSessionPort>,
    pub routine_models: Option<Arc<BotRoutineModelService>>,
    /// The live Bot runtime: stalls, claim checks, lessons, learning and health. `None` in tests
    /// that script the session.
    pub bots: Option<Arc<DesktopBotRuntime>>,
    /// Whether a routine's results may alert the person.
    pub routine_notifies: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub configured_servers: Arc<dyn Fn() -> Vec<McpServer> + Send + Sync>,
    pub existing_connector: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub with_client: DesktopWithConnectorClient,
    pub validate_presets: bool,
    pub supported: bool,
    pub mail_available: bool,
    pub canonical_chat: CanonicalChatFn,
    pub schedules_enabled: Arc<dyn Fn() -> BoxFuture<'static, Result<bool, String>> + Send + Sync>,
    /// What a reduced chat's access calls a connector and Schedules.
    pub source_selection_ids: Option<SourceSelectionIds>,
    /// Keeps a watched connection open between its checks.
    pub retain_source: Option<RetainConnector>,
    pub known_bot: Arc<dyn Fn(String) -> BoxFuture<'static, Result<bool, String>> + Send + Sync>,
    pub is_paused: Arc<dyn Fn(String) -> BoxFuture<'static, Result<bool, String>> + Send + Sync>,
    pub with_bot_mutation: Option<WithBotMutationFn>,
    pub home_path: HomePathFn,
    pub shell_authorize: ShellAuthorizeFn,
    pub raise_issue: Arc<dyn Fn(BotIssueRaise) -> Result<(), String> + Send + Sync>,
    pub resolve_issue: ResolveIssueFn,
    pub deliver: Arc<dyn Fn(BotDeliveryInput) -> Result<BotDeliveryOutcome, String> + Send + Sync>,
    pub on_changed: Arc<dyn Fn(&str) + Send + Sync>,
    /// The person's hooks, for `RoutineRun` and `RoutineFailed`.
    pub hooks: Option<aiden_hooks::HookService>,
    pub secrets: Option<Arc<dyn McpSecretStore>>,
    pub approvals: Option<Arc<aiden_mcp::approvals::McpStdioApprovalStore>>,
    pub environment: EnvSnapshot,
    pub enabled: bool,
}

/// Runs a Bot's routine hooks; what they print goes to the log, never to the Bot
/// (scheduled-bot-routines-main.ts:149-154).
fn routine_hooks(
    hooks: aiden_hooks::HookService,
    handle: tokio::runtime::Handle,
) -> Arc<dyn Fn(BotRoutineHookEvent) + Send + Sync> {
    Arc::new(move |ran| {
        let _on_runtime = handle.enter();
        aiden_hooks::observe_bot_routine_hooks(&hooks, &ran.event, &ran.cwd, &ran.payload, |bot_id, lines| {
            eprintln!(
                "aiden: Bot {bot_id} routine hook messages: {}",
                aiden_hooks::hook_lines_for_log(&lines).join("\n")
            );
        });
    })
}

fn recovery_run_of(run: ScheduledRun) -> RecoveryScheduledRun {
    RecoveryScheduledRun {
        id: run.id,
        task_id: run.task_id,
        started_at: run.started_at,
        finished_at: run.finished_at,
        result: run.result,
        output: run.output,
        error: run.error,
        failure: run.failure,
        claim_check: run.claim_check,
    }
}

fn recovery_trigger_of(trigger: &ScheduledRunTrigger) -> RecoveryRunTrigger {
    match trigger {
        ScheduledRunTrigger::Automatic { fire_time, .. } => RecoveryRunTrigger::Automatic { fire_time: *fire_time },
        ScheduledRunTrigger::Manual { key } => RecoveryRunTrigger::Manual { key: key.clone() },
        ScheduledRunTrigger::Event { event_id, .. } => RecoveryRunTrigger::Event { event_id: event_id.clone() },
        ScheduledRunTrigger::Retry { request_id, failed_run_id, attempt, verified_tool_free, observe_only, .. } => {
            RecoveryRunTrigger::Retry {
                request_id: request_id.clone(),
                failed_run_id: failed_run_id.clone(),
                attempt: *attempt,
                verified_tool_free: *verified_tool_free,
                observe_only: *observe_only,
            }
        }
        ScheduledRunTrigger::CatchUp { missed_run_id, .. } => {
            RecoveryRunTrigger::CatchUp { missed_run_id: missed_run_id.clone() }
        }
    }
}

fn imcp_binding_of(binding: &BotConnectorWatchBinding) -> HostResult<ImcpMailWatchBinding> {
    if !binding.is_mail() {
        return Err(BotConnectorWatchError::invalid("Choose a source matching this watch template."));
    }
    let mailbox =
        binding.mailbox.clone().ok_or_else(|| BotConnectorWatchError::invalid("This Mail watch has no mailbox."))?;
    let account =
        binding.account.clone().ok_or_else(|| BotConnectorWatchError::invalid("This Mail watch has no account."))?;
    Ok(ImcpMailWatchBinding {
        adapter: binding.adapter.clone(),
        server_id: binding.server_id.clone(),
        connection: binding.connection.clone(),
        tools: binding.tools.clone(),
        labels: binding.labels.clone(),
        mailbox,
        account,
    })
}

fn composio_binding_of(binding: &BotConnectorWatchBinding) -> HostResult<ComposioCalendarWatchBinding> {
    if !binding.is_calendar() {
        return Err(BotConnectorWatchError::invalid("Choose a source matching this watch template."));
    }
    let account_id = binding
        .account_id
        .clone()
        .ok_or_else(|| BotConnectorWatchError::invalid("This Calendar watch has no account."))?;
    let calendar_id = binding
        .calendar_id
        .clone()
        .ok_or_else(|| BotConnectorWatchError::invalid("This Calendar watch has no calendar."))?;
    let contract = binding
        .contract
        .clone()
        .ok_or_else(|| BotConnectorWatchError::invalid("This Calendar watch has no accepted read contract."))?;
    Ok(ComposioCalendarWatchBinding {
        adapter: binding.adapter.clone(),
        server_id: binding.server_id.clone(),
        connection: binding.connection.clone(),
        tools: binding.tools.clone(),
        labels: binding.labels.clone(),
        account_id,
        calendar_id,
        contract,
    })
}

/// A run's own admission as the Calendar source reads it. The run keeps and releases it.
fn task_lease(admission: &BotRuntimeAuthorityAdmission) -> TaskAdmission {
    let signal = AbortSignal::new();
    if admission.signal.aborted() {
        signal.abort(admission.signal.reason());
    }
    let mut lease = TaskAdmission::new(admission.authority.connections.clone(), signal);
    let admission = admission.clone();
    lease.revalidate_fn = Arc::new(move || {
        let current = admission.revalidate_before_effect().map_err(|error| error.message);
        Box::pin(std::future::ready(current))
    });
    lease
}

/// Checks one accepted Calendar watch source against the connection as it is now.
type CalendarExecutionCheck = Arc<
    dyn Fn(
            String,
            BotConnectorWatchBinding,
            AbortSignal,
            Option<BotRuntimeAuthorityAdmission>,
        ) -> BoxFuture<'static, Result<(), String>>
        + Send
        + Sync,
>;

/// The mounted desktop Bot routine-event host.
pub struct DesktopBotEventRoutinesHost {
    profile_dir: PathBuf,
    clock: Arc<dyn Clock>,
    schedule_store: Arc<BotScheduleStore>,
    event_routines: BotEventRoutineStore,
    notes: BotRoutineNotesStore,
    url_authority: Arc<dyn BotUrlWatchAuthority>,
    sessions: Arc<dyn DesktopRoutineSessionPort>,
    routine_core: ScheduleServiceCore,
    routines: BotRoutineService,
    recovery: Arc<BotRoutineRecovery>,
    catch_up_trigger: Arc<BotRoutineCatchUpTrigger>,
    wake_ups: BotWakeUps,
    runner: BotEventRunner,
    dispatcher: BotRoutineEventDispatcher,
    connector_service: Arc<BotConnectorWatchService>,
    calendar_check: CalendarExecutionCheck,
    watches: BotWatches,
    folders: BotFolderWatches,
    webhook: Arc<BotWebhookHandler>,
    notifications: BotNotificationFeed,
    signals: Arc<HostSignals>,
    /// The runner's and the dispatcher's way back to the parts built after them; emptied on
    /// shutdown, or the three would keep each other.
    folders_slot: Arc<LateSlot<BotFolderWatches>>,
    connector_service_slot: Arc<LateSlot<Arc<BotConnectorWatchService>>>,
    driver: Mutex<Option<std::thread::JoinHandle<()>>>,
    stopped: Arc<AtomicBool>,
    enabled: bool,
    started: Arc<AtomicBool>,
}

impl DesktopBotEventRoutinesHost {
    pub fn new(deps: DesktopRoutineEventsDeps) -> Result<Arc<Self>, String> {
        let profile_dir = deps.profile_dir.clone();
        let clock = Arc::clone(&deps.clock);
        let handle = deps.handle.clone();
        let bot_store = Arc::clone(&deps.bot_store);
        let capability_store = Arc::clone(&deps.capability_store);
        let schedule_store = Arc::clone(&deps.schedule_store);
        let event_routines = deps.event_routines.clone();
        let sessions = Arc::clone(&deps.sessions);
        let routine_models = deps.routine_models.clone();
        let configured_servers = Arc::clone(&deps.configured_servers);
        let existing_connector = Arc::clone(&deps.existing_connector);
        let with_client = Arc::clone(&deps.with_client);
        let validate_presets = deps.validate_presets;
        let supported = deps.supported;
        let mail_available = deps.mail_available;
        let canonical_chat = Arc::clone(&deps.canonical_chat);
        let schedules_enabled = Arc::clone(&deps.schedules_enabled);
        let known_bot = Arc::clone(&deps.known_bot);
        let is_paused = Arc::clone(&deps.is_paused);
        let with_bot_mutation = deps.with_bot_mutation.clone();
        let home_path = Arc::clone(&deps.home_path);
        let shell_authorize = Arc::clone(&deps.shell_authorize);
        let raise_issue = Arc::clone(&deps.raise_issue);
        let resolve_issue = Arc::clone(&deps.resolve_issue);
        let deliver = Arc::clone(&deps.deliver);
        let on_changed = Arc::clone(&deps.on_changed);
        let enabled = deps.enabled;
        let now_fn: Arc<dyn Fn() -> i64 + Send + Sync> = {
            let clock = Arc::clone(&clock);
            Arc::new(move || clock.now_ms())
        };
        let notes = BotRoutineNotesStore::new(
            {
                let profile_dir = profile_dir.clone();
                Arc::new(move || profile_dir.clone())
            },
            {
                let now = Arc::clone(&now_fn);
                Arc::new(move || now())
            },
        );
        let url_authority =
            create_bot_url_watch_authority(Arc::new(CapabilityUrlWatchPersistence(Arc::clone(&capability_store))));
        let set_timer = desktop_set_timer(&handle);
        let runtime_ports = Arc::new(DesktopRoutineExecutorPorts::new(
            handle.clone(),
            Arc::clone(&sessions),
            Arc::clone(&bot_store),
            notes.clone(),
            routine_models.clone(),
            Arc::clone(&home_path),
            deps.bots.clone(),
        ));
        let undelivered: Arc<Mutex<HashSet<String>>> = Arc::default();

        // Real Bot routine recovery (retry transient failures, raise person-fixable issues, auto-pause).
        let recovery = Arc::new(BotRoutineRecovery::new(BotRoutineRecoveryDeps {
            runs: {
                let store = Arc::clone(&schedule_store);
                Arc::new(move |task_id: &str| Ok(store.runs(task_id).into_iter().map(recovery_run_of).collect()))
            },
            add_routine_retry: {
                let store = Arc::clone(&schedule_store);
                Arc::new(move |task_id: &str, input: AddRoutineRetryInput| {
                    let pending = PendingRoutineFire {
                        request_id: aiden_bots::scheduled_routines::bot_routine_retry_request_id(
                            &input.failed_run_id,
                            input.attempt,
                        ),
                        fire_time: input.at,
                        retry: true,
                        failed_run_id: Some(input.failed_run_id.clone()),
                        attempt: Some(input.attempt),
                        verified_tool_free: input.verified_tool_free,
                        observe_only: false,
                        routine_timing: None,
                        prompt_snapshot: None,
                    };
                    store.add_routine_retry(task_id, &pending)
                })
            },
            can_retry_routine_request: {
                let ports = Arc::clone(&runtime_ports);
                Arc::new(move |bot_id: &str, request_id: &str| {
                    Ok(ports.can_retry_routine_request(bot_id, request_id).unwrap_or(false))
                })
            },
            pause_after_failed_run: {
                let store = Arc::clone(&schedule_store);
                Arc::new(move |task_id: &str, run_id: &str| store.pause_after_failed_run(task_id, run_id))
            },
            raise_issue: Arc::clone(&raise_issue),
            resolve_issue: Arc::clone(&resolve_issue),
            after_person_failure: deps.bots.clone().map(|bots| {
                let handle = handle.clone();
                Arc::new(move |bot_id: &str, routine_id: &str| {
                    let (bots, bot_id, routine_id) = (Arc::clone(&bots), bot_id.to_owned(), routine_id.to_owned());
                    drop(handle.spawn_blocking(move || {
                        bots.check_bot_health(&bot_id, BotHealthTrigger::AfterFailure, Some(&routine_id));
                    }));
                }) as Arc<dyn Fn(&str, &str) + Send + Sync>
            }),
        }));

        // The Bot routine executor delivers through the real delivery funnel and runs recovery.
        let deliver_for_executor = {
            let deliver = Arc::clone(&deliver);
            let undelivered = Arc::clone(&undelivered);
            let notifies = Arc::clone(&deps.routine_notifies);
            Arc::new(move |input: BotRoutineDeliveryInput| -> Result<(), String> {
                let request_id = input.request_id.clone();
                let notify = notifies(&input.task_id);
                let payload = BotDeliveryInput {
                    bot_id: input.bot_id,
                    class: aiden_bots::delivery::BotDeliveryClass::RoutineResult,
                    required_capability: None,
                    dedupe_key: input.request_id.clone(),
                    title: input.title,
                    body: input.body,
                    status: input.status,
                    routine_task: Some(BotDeliveryRoutineTask { id: input.task_id, notify }),
                    request_id: Some(request_id.clone()),
                    chat_id: None,
                    quiet: None,
                    publication: None,
                };
                match deliver(payload) {
                    Ok(_) => {
                        locked(&undelivered).remove(&request_id);
                        Ok(())
                    }
                    Err(error) => {
                        locked(&undelivered).insert(request_id);
                        Err(error)
                    }
                }
            })
        };
        let after_run_executor = {
            let recovery = Arc::clone(&recovery);
            let raise_issue = Arc::clone(&raise_issue);
            let resolve_issue = Arc::clone(&resolve_issue);
            let schedule_store = Arc::clone(&schedule_store);
            let event_store = event_routines.clone();
            let handle = handle.clone();
            let bots = deps.bots.clone();
            let on_changed = Arc::clone(&on_changed);
            Arc::new(
                move |task: &ScheduledTask,
                      run: &ScheduledRun,
                      trigger: &ScheduledRunTrigger|
                      -> Result<bool, String> {
                    if let Some(bots) = &bots {
                        bots.services.learning.after_routine_run(task);
                    }
                    let is_event = task.bot_id.is_some() && task.routine_schedule.is_none();
                    if is_event {
                        let store = schedule_store.clone();
                        let raise = Arc::clone(&raise_issue);
                        let resolve = Arc::clone(&resolve_issue);
                        let ports = EventRoutineAfterRunPorts {
                            store: event_store.clone(),
                            runs: Arc::new(move |id: String| {
                                let store = store.clone();
                                Box::pin(async move {
                                    tokio::task::spawn_blocking(move || Ok(store.runs(&id)))
                                        .await
                                        .map_err(|error| error.to_string())?
                                })
                            }),
                            raise_issue: Arc::new(move |input: BotIssueRaise| {
                                let result = raise(input);
                                Box::pin(async move { result })
                            }),
                            resolve_issue: Arc::new(move |bot_id: String, key: String, resolution: String| {
                                let result = match resolution.as_str() {
                                    "fixed" => resolve(&bot_id, &key, BotIssueResolution::Fixed).map(|_| ()),
                                    _ => Ok(()),
                                };
                                Box::pin(async move { result })
                            }),
                            changed: {
                                let on_changed = Arc::clone(&on_changed);
                                Arc::new(move |bot_id: String| on_changed(&bot_id))
                            },
                        };
                        return Ok(run_on_handle(&handle, event_routine_after_run(task, run, &ports))
                            .map(|_| false)
                            .unwrap_or(false));
                    }
                    let recovered_task = RecoveryScheduledTask {
                        id: task.id.clone(),
                        bot_id: task.bot_id.clone(),
                        name: (!task.name.is_empty()).then(|| task.name.clone()),
                        enabled: task.enabled,
                        enabled_at: None,
                        next_run_at: task.next_run_at,
                        is_once: matches!(
                            task.routine_schedule,
                            Some(aiden_bots::scheduled_routines::BotRoutineSchedule::Once { .. })
                        ),
                    };
                    let recovered_run = recovery_run_of(run.clone());
                    let recovered_trigger = recovery_trigger_of(trigger);
                    recovery.after_run(&recovered_task, &recovered_run, &recovered_trigger)
                },
            )
        };
        let broadcast_for_executor = {
            let on_changed = Arc::clone(&on_changed);
            Arc::new(move |_task_id: &str, bot_id: &str, _run: &ScheduledRun| on_changed(bot_id))
        };
        let ports_for_executor = Arc::clone(&runtime_ports);
        let executor = BotRoutineExecutor::new(BotRoutineExecutorDeps {
            store: (*schedule_store).clone(),
            ports: Arc::new(move || Ok(Arc::clone(&ports_for_executor) as Arc<dyn BotRoutineExecutorPorts>)),
            deliver: Some(deliver_for_executor),
            after_run: Some(after_run_executor),
            hook_dispatch: deps.hooks.map(|hooks| routine_hooks(hooks, handle.clone())),
            analytics: Some(Arc::new(|ran| report_bot_routine_ran(&ran.trigger, &ran.result))),
            broadcast: Some(broadcast_for_executor),
            now: Some(Arc::clone(&now_fn)),
        });

        let folders_slot: Arc<LateSlot<BotFolderWatches>> = Arc::default();
        let runner = create_bot_event_runner(BotEventRunnerDependencies {
            execute: {
                let executor = executor.clone();
                Arc::new(move |task: ScheduledTask, options: EventExecutorRunOptions| {
                    let executor = executor.clone();
                    Box::pin(async move {
                        let bot_signal = BotAbortSignal::new();
                        let abort_target = bot_signal.clone();
                        let wait = options.signal.clone();
                        let bridge = tokio::spawn(async move {
                            wait.cancelled().await;
                            abort_target.abort("This operation was aborted");
                        });
                        let restriction = bot_connector_execution_restriction();
                        let run = tokio::task::spawn_blocking(move || {
                            with_blocking_connector_restriction(restriction, || {
                                executor.run(
                                    &task,
                                    BotRoutineRunOptions {
                                        run_id: Some(options.run_id),
                                        trigger: Some(options.trigger),
                                        signal: bot_signal,
                                    },
                                )
                            })
                        })
                        .await
                        .map_err(|error| error.to_string())?;
                        bridge.abort();
                        run
                    })
                })
            },
            undelivered: {
                let undelivered = Arc::clone(&undelivered);
                Arc::new(move |request_id: &str| locked(&undelivered).contains(request_id))
            },
            run_started: Some({
                let folders = Arc::clone(&folders_slot);
                Arc::new(move |routine: &BotEventRoutine| {
                    if let Some(folders) = folders.get() {
                        folders.run_started(routine);
                    }
                })
            }),
            run_ended: Some({
                let folders = Arc::clone(&folders_slot);
                Arc::new(move |routine: &BotEventRoutine| {
                    if let Some(folders) = folders.get() {
                        folders.run_ended(routine);
                    }
                })
            }),
        });

        // Real protected model-ownership ports for event routines.
        let (prepare_execution, claim_execution) = match &routine_models {
            Some(models) => {
                let models_for_prepare = Arc::clone(models);
                let prepare: aiden_bot_routine_events::dispatcher::EventPreparePort =
                    Arc::new(move |routine: BotEventRoutine| {
                        let models = Arc::clone(&models_for_prepare);
                        Box::pin(async move { models.prepare_routine_claim(&routine.bot_id, &routine.id) })
                    });
                let models_for_claim = Arc::clone(models);
                let claim: aiden_bot_routine_events::dispatcher::EventClaimPort = Arc::new(
                    move |routine: BotEventRoutine, event: DispatchedRunEvent, expected_choice_hash: Option<String>| {
                        let models = Arc::clone(&models_for_claim);
                        Box::pin(async move {
                            let task = event_routine_task(&routine);
                            let trigger = ScheduledRunTrigger::Event {
                                event_id: event.event_id.clone(),
                                source: event.source.to_owned(),
                                payload: event.payload.clone(),
                            };
                            let input = aiden_bots::scheduled_routines::bot_routine_execution_input(&task, &trigger)
                                .map_err(|error| error.to_string())?;
                            let restriction = bot_connector_execution_restriction();
                            let claim = BotRoutineClaimInput {
                                request_id: input.request_id,
                                peer_origin: None,
                                routine_origin: Some(input.routine_origin),
                                connector_server_id: restriction
                                    .as_ref()
                                    .map(|r| r.binding.server_id.clone())
                                    .or_else(|| routine.connector.as_ref().map(|c| c.binding.server_id.clone())),
                                connector_restriction: restriction.as_ref().and_then(connector_restriction_json),
                                scheduled_for: input.routine_timing.scheduled_for,
                                timezone: input.routine_timing.timezone,
                                retry_of: input.retry_of,
                                expected_choice_hash,
                            };
                            models.claim(&routine.bot_id, &claim).map(|_| ()).map_err(|error| error.to_string())
                        })
                    },
                );
                let (prepare, claim) = create_event_model_ownership_ports(prepare, claim);
                (Some(prepare), Some(claim))
            }
            None => (None, None),
        };

        let connector_service_slot: Arc<LateSlot<Arc<BotConnectorWatchService>>> = Arc::default();

        let dispatcher = create_bot_routine_event_dispatcher(BotRoutineEventDispatcherDependencies {
            store: Arc::new(event_routines.clone()),
            run: {
                let runner = runner.clone();
                Arc::new(move |routine: BotEventRoutine, event: DispatchedRunEvent, signal: Option<AbortSignal>| {
                    let runner = runner.clone();
                    Box::pin(async move { runner.run(&routine, &event, signal).await })
                })
            },
            prepare_routine_execution: prepare_execution,
            claim_routine_execution: claim_execution,
            claim_failed: {
                let event_store = event_routines.clone();
                let raise_issue = Arc::clone(&raise_issue);
                let changed = Arc::clone(&on_changed);
                let handle = handle.clone();
                Some(Arc::new(move |routine: BotEventRoutine, error: String| {
                    let event_store = event_store.clone();
                    let raise_issue = Arc::clone(&raise_issue);
                    let changed = Arc::clone(&changed);
                    let handle = handle.clone();
                    Box::pin(async move {
                        let _ = &handle;
                        let routines = event_store.all().await?;
                        let fresh =
                            routines.into_iter().find(|row| row.id == routine.id && row.bot_id == routine.bot_id);
                        let pending = fresh
                            .as_ref()
                            .and_then(|row| row.running.as_ref())
                            .is_some_and(|running| running.iter().any(|receipt| receipt.claim_pending == Some(true)));
                        if !pending {
                            return Ok(());
                        }
                        let changed_choice = error.contains("original model choice changed");
                        let body = if changed_choice {
                            "An event is safely retained, but its model, thinking or fallback choice changed before ownership was saved. Restore the original Model choices to retry it, or delete the routine to cancel the retained event. New events cannot replace its payload."
                        } else {
                            "An event is safely retained while its original execution choice is unavailable. Check the routine's Model settings and access. Aiden retries while it runs; delete the routine to cancel the retained event."
                        };
                        raise_issue(BotIssueRaise {
                            bot_id: routine.bot_id.clone(),
                            kind: aiden_bots::issues::BotIssueKind::RoutineFailed,
                            dedupe_key: format!("event_claim:{}", routine.id),
                            title: format!("{} needs its original model", routine.name),
                            body: body.to_owned(),
                            routine_id: Some(routine.id.clone()),
                            access: None,
                            actions: vec![],
                            quiet: false,
                        })?;
                        changed(&routine.bot_id);
                        Ok(())
                    })
                }))
            },
            claim_recovered: {
                let event_store = event_routines.clone();
                let resolve_issue = Arc::clone(&resolve_issue);
                Some(Arc::new(move |routine: BotEventRoutine| {
                    let event_store = event_store.clone();
                    let resolve_issue = Arc::clone(&resolve_issue);
                    Box::pin(async move {
                        let routines = event_store.all().await?;
                        let fresh =
                            routines.into_iter().find(|row| row.id == routine.id && row.bot_id == routine.bot_id);
                        let pending = fresh
                            .as_ref()
                            .and_then(|row| row.running.as_ref())
                            .is_some_and(|running| running.iter().any(|receipt| receipt.claim_pending == Some(true)));
                        if pending {
                            return Ok(());
                        }
                        drop(resolve_issue(
                            &routine.bot_id,
                            &format!("event_claim:{}", routine.id),
                            BotIssueResolution::Fixed,
                        ));
                        Ok(())
                    })
                }))
            },
            authorize_run: Some({
                let slot = Arc::clone(&connector_service_slot);
                let event_store = event_routines.clone();
                let raise_issue = Arc::clone(&raise_issue);
                let changed = Arc::clone(&on_changed);
                let is_paused = Arc::clone(&is_paused);
                Arc::new(move |routine: BotEventRoutine| {
                    let slot = Arc::clone(&slot);
                    let event_store = event_store.clone();
                    let raise_issue = Arc::clone(&raise_issue);
                    let changed = Arc::clone(&changed);
                    let is_paused = Arc::clone(&is_paused);
                    Box::pin(async move {
                        let connector = matches!(
                            routine.trigger,
                            aiden_bots::routine_trigger::BotRoutineTrigger::Watch {
                                source: aiden_bots::routine_trigger::BotWatchSource::Connector { .. },
                                ..
                            }
                        );
                        if !connector {
                            if is_paused(routine.bot_id.clone()).await.unwrap_or(false) {
                                return Err("This Bot is paused.".to_owned());
                            }
                            return Ok(RunGrant::new(AbortSignal::new(), || {}));
                        }
                        let Some(service) = slot.get() else {
                            return Err("Connector watches are unavailable.".to_owned());
                        };
                        match service.authorize(routine.clone()).await {
                            Ok(grant) => Ok(grant),
                            Err(error) => {
                                let fresh = event_store.list(&routine.bot_id).await.ok().and_then(|rows| {
                                    rows.into_iter()
                                        .find(|row| row.id == routine.id && row.updated_at == routine.updated_at)
                                });
                                if let Some(paused) = fresh
                                    && paused.enabled
                                    && paused.watch.is_some()
                                {
                                    drop(
                                        event_store
                                            .update(
                                                &routine.bot_id,
                                                &routine.id,
                                                aiden_bot_routine_events::store::BotEventRoutineUpdateInput {
                                                    enabled: Some(false),
                                                    ..Default::default()
                                                },
                                            )
                                            .await,
                                    );
                                    drop(raise_issue(BotIssueRaise {
                                        bot_id: routine.bot_id.clone(),
                                        kind: aiden_bots::issues::BotIssueKind::RoutinePaused,
                                        dedupe_key: format!("watch_failed:{}", routine.id),
                                        title: format!("Turned off {}", routine.name),
                                        body: format!(
                                            "Its watch couldn't continue: {error}. Check its source or access, then turn it back on."
                                        ),
                                        routine_id: Some(routine.id.clone()),
                                        access: None,
                                        actions: vec![],
                                        quiet: false,
                                    }));
                                    changed(&routine.bot_id);
                                }
                                Err(error)
                            }
                        }
                    })
                })
            }),
            is_paused: {
                let is_paused = Arc::clone(&is_paused);
                Arc::new(move |bot_id: String| {
                    let is_paused = Arc::clone(&is_paused);
                    Box::pin(async move { is_paused(bot_id).await.unwrap_or(false) })
                })
            },
            limits: None,
            payload_chars: None,
            merge_held: None,
            held_dropped: None,
            now: {
                let now = Arc::clone(&now_fn);
                Arc::new(move || now())
            },
            time_zone: Arc::new(aiden_schedule::system_timezone),
            set_timer: Arc::clone(&set_timer),
            on_error: Some(Arc::new(|error| eprintln!("bots: A Bot event routine did not run: {error}"))),
        });

        let dispatcher_emit: Arc<dyn EventEmitPort> = Arc::new(dispatcher.clone());
        let signals =
            Arc::new(HostSignals { rearm: Arc::new(tokio::sync::Notify::new()), on_changed: Arc::clone(&on_changed) });
        let connector_changed = {
            let signals = Arc::clone(&signals);
            Arc::new(move |bot_id: String| {
                (signals.on_changed)(&bot_id);
                signals.rearm.notify_one();
            })
        };

        // Real scheduler core, routine service, catch-up, wake-ups and notes.
        let routine_core = ScheduleServiceCore::new(ScheduleServiceCoreDeps {
            store: (*schedule_store).clone(),
            claim_routine_execution: match &routine_models {
                Some(models) => {
                    let models = Arc::clone(models);
                    Some(Arc::new(move |task: &ScheduledTask, trigger: &ScheduledRunTrigger| {
                        if task.wake_up.is_some() {
                            return Ok(());
                        }
                        let input = aiden_bots::scheduled_routines::bot_routine_execution_input(task, trigger)?;
                        let claim = BotRoutineClaimInput {
                            request_id: input.request_id,
                            peer_origin: None,
                            routine_origin: Some(input.routine_origin),
                            connector_server_id: None,
                            connector_restriction: None,
                            scheduled_for: input.routine_timing.scheduled_for,
                            timezone: input.routine_timing.timezone,
                            retry_of: input.retry_of,
                            expected_choice_hash: None,
                        };
                        models
                            .claim(task.bot_id.as_deref().unwrap_or_default(), &claim)
                            .map(|_| ())
                            .map_err(|error| error.to_string())
                    }))
                }
                None => None,
            },
            run: {
                let executor = executor.clone();
                Arc::new(
                    move |task: &ScheduledTask,
                          run_id: Option<String>,
                          trigger: Option<ScheduledRunTrigger>,
                          signal: BotAbortSignal|
                          -> Result<ScheduledRun, String> {
                        executor.run(task, BotRoutineRunOptions { run_id, trigger, signal })
                    },
                )
            },
            now: Some(Arc::clone(&now_fn)),
        });
        let routines = BotRoutineService::new(BotRoutineServiceDeps {
            store: (*schedule_store).clone(),
            scheduler: routine_core.clone(),
            bot_exists: {
                let bot_store = Arc::clone(&bot_store);
                Arc::new(move |bot_id: &str| bot_store.get(bot_id).ok().flatten().is_some())
            },
            is_paused: Some({
                let is_paused = Arc::clone(&is_paused);
                let handle = handle.clone();
                Arc::new(move |bot_id: &str| {
                    let is_paused = Arc::clone(&is_paused);
                    let handle = handle.clone();
                    Ok(run_on_handle(&handle, async move { is_paused(bot_id.to_owned()).await.unwrap_or(false) }))
                })
            }),
            default_timezone: Arc::new(aiden_schedule::system_timezone),
            notify_changed: Some({
                let changed = Arc::clone(&on_changed);
                Arc::new(move |bot_id: &str, _routine_id: &str, _removed: bool| changed(bot_id))
            }),
            routine_deleted: Some({
                let notes = notes.clone();
                let bots = deps.bots.clone();
                let authority = Arc::clone(&url_authority);
                let resolve_issue = Arc::clone(&resolve_issue);
                let handle = handle.clone();
                Arc::new(move |bot_id: &str, routine_id: &str| {
                    drop(notes.clear(bot_id, routine_id));
                    if let Some(bots) = &bots {
                        if let Err(error) = bots.services.waits.clear_for_routine(bot_id, routine_id) {
                            eprintln!("bots: A deleted routine's waits were not removed: {error}");
                        }
                        if let Err(error) = bots.services.lessons.forget_routine(bot_id, routine_id) {
                            eprintln!("bots: A deleted routine's lessons were not removed: {error}");
                        }
                        if let Err(error) = resolve_deleted_routine_issues(&bots.services.issues, bot_id, routine_id) {
                            eprintln!("bots: A deleted routine's issues were not settled: {error}");
                        }
                    }
                    let authority = Arc::clone(&authority);
                    let bot_id_owned = bot_id.to_owned();
                    let routine_id_owned = routine_id.to_owned();
                    run_on_handle(&handle, async move {
                        drop(authority.revoke(&bot_id_owned, &routine_id_owned).await);
                    });
                    if let Some(sessions) = bots.as_ref().map(|bots| bots.sessions.clone()) {
                        let slot = SessionSlot::of(bot_id, Some(routine_id));
                        let removed = run_on_handle(&handle, async move { sessions.destroy_routine(&slot).await });
                        if let Err(error) = removed {
                            eprintln!("bots: A deleted routine's conversation was not removed: {error}");
                        }
                    }
                    for key in [
                        format!("event_claim:{routine_id}"),
                        format!("event_folder:{routine_id}"),
                        format!("event_failed:{routine_id}"),
                    ] {
                        drop(resolve_issue(bot_id, &key, BotIssueResolution::Fixed));
                    }
                    Ok(())
                })
            }),
            routine_resumed: Some({
                let recovery = Arc::clone(&recovery);
                Arc::new(move |bot_id: &str, routine_id: &str| recovery.resumed(bot_id, routine_id))
            }),
            now: Some(Arc::clone(&now_fn)),
        });
        let wake_ups = BotWakeUps::new(BotWakeUpDependencies {
            list: {
                let store = Arc::clone(&schedule_store);
                Arc::new(move || store.list())
            },
            routines: routines.clone(),
            timezone: Arc::new(aiden_schedule::system_timezone),
            generation: {
                let bot_store = Arc::clone(&bot_store);
                Arc::new(move |bot_id: &str| bot_store.wake_up_generation(bot_id).map_err(|error| error.to_string()))
            },
            now: Arc::clone(&now_fn),
        });
        let catch_up = Arc::new(BotRoutineCatchUp::new(
            (*schedule_store).clone(),
            routine_core.clone(),
            Some(Arc::clone(&now_fn)),
        ));
        let (catch_up_tx, catch_up_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let catch_up_tx = Arc::new(catch_up_tx);
        let catch_up_trigger = Arc::new(BotRoutineCatchUpTrigger::new({
            let catch_up_tx = Arc::clone(&catch_up_tx);
            Arc::new(move |bot_id: &str| {
                drop(catch_up_tx.send(bot_id.to_owned()));
            })
        }));

        // Connector watch hosts: iMCP Mail + Composio Calendar over real MCP clients.
        let connector_env = Arc::new(DesktopConnectorEnvironment {
            profile_dir: profile_dir.clone(),
            clock: Arc::clone(&clock),
            configured_servers: Arc::clone(&configured_servers),
            existing_connector: Arc::clone(&existing_connector),
            with_client: Arc::clone(&with_client),
            validate_presets,
            supported,
            mail_available,
            capability_store: Arc::clone(&capability_store),
            canonical_chat: Arc::clone(&canonical_chat),
            schedules_enabled: Arc::clone(&schedules_enabled),
            source_selection_ids: deps.source_selection_ids.clone(),
            is_paused: Arc::clone(&is_paused),
        });
        let mail_host = create_imcp_mail_host(DesktopImcpMailPorts { env: Arc::clone(&connector_env) });
        let calendar_host = create_composio_calendar_host(DesktopCalendarPorts { env: Arc::clone(&connector_env) });
        let calendar_check: CalendarExecutionCheck = {
            let calendar = calendar_host.clone();
            Arc::new(move |bot_id, binding, signal, admission| {
                let calendar = calendar.clone();
                Box::pin(async move {
                    let binding = composio_binding_of(&binding).map_err(|error| error.to_string())?;
                    let held = admission.as_ref().map(task_lease);
                    calendar.validate(&bot_id, &binding, signal, held).await.map_err(|error| error.to_string())
                })
            })
        };
        let source_inspector =
            Arc::new(create_composio_source_inspection(desktop_source_inspection_ports(Arc::clone(&connector_env))));
        let connector_service = Arc::new(create_bot_connector_watch_service(BotConnectorWatchServicePorts {
            store: event_routines.clone(),
            supported: {
                let env = Arc::clone(&connector_env);
                Arc::new(move || env.supported)
            },
            mail_available: {
                let env = Arc::clone(&connector_env);
                Some(Arc::new(move || env.mail_available))
            },
            calendar_available: {
                let calendar = calendar_host.clone();
                Some(Arc::new(move || calendar.available()))
            },
            known_bot: {
                let known_bot = Arc::clone(&known_bot);
                Arc::new(move |bot_id: String| {
                    let known_bot = Arc::clone(&known_bot);
                    Box::pin(async move {
                        let known = known_bot(bot_id).await?;
                        Ok(known)
                    })
                })
            },
            discover: {
                let env = Arc::clone(&connector_env);
                let mail = mail_host.clone();
                let calendar = calendar_host.clone();
                let inspector = Arc::clone(&source_inspector);
                Arc::new(move |bot_id: String, signal: AbortSignal, assert_active: CheckFn| {
                    let env = Arc::clone(&env);
                    let mail = mail.clone();
                    let calendar = calendar.clone();
                    let inspector = Arc::clone(&inspector);
                    Box::pin(async move {
                        assert_active().await?;
                        let configured = (env.configured_servers)();
                        let mail_servers: Vec<McpServer> = if env.mail_available {
                            configured
                                .iter()
                                .filter(|server| server.preset_id.as_deref() == Some("imcp"))
                                .filter(|server| server.enabled && mcp_server_offers_tools(Some(server.exposure)))
                                .cloned()
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let composio_servers: Vec<McpServer> = configured
                            .iter()
                            .filter(|server| {
                                if env.validate_presets {
                                    aiden_composio::service_tool::is_composio_service_server(server)
                                } else {
                                    server.enabled
                                        && mcp_server_offers_tools(Some(server.exposure))
                                        && (server.preset_id.as_deref() == Some("composio")
                                            || server.id == "composio"
                                            || server.id == "preset-composio")
                                }
                            })
                            .filter(|server| server.enabled && mcp_server_offers_tools(Some(server.exposure)))
                            .cloned()
                            .collect();
                        let calendar_available = calendar.available();
                        // Mail first, then Composio, whatever server answers first.
                        let sources = mail_servers
                            .iter()
                            .map(|server| (server, true))
                            .chain(composio_servers.iter().map(|server| (server, false)));
                        let answers = ask_servers(sources, |(server, is_mail)| {
                            let (signal, assert_active) = (signal.clone(), assert_active.clone());
                            let (bot_id, mail, calendar, inspector) = (&bot_id, &mail, &calendar, &inspector);
                            async move {
                                assert_active().await?;
                                let found: Result<Vec<BotConnectorWatchBinding>, _> = if is_mail {
                                    let found =
                                        mail.discover(bot_id, &server.id, signal.clone(), assert_active.clone()).await;
                                    found.map(|found| found.into_iter().map(BotConnectorWatchBinding::from).collect())
                                } else if calendar_available {
                                    let found = calendar
                                        .discover(bot_id, &server.id, signal.clone(), assert_active.clone())
                                        .await;
                                    found.map(|found| found.into_iter().map(BotConnectorWatchBinding::from).collect())
                                } else {
                                    let inspected = inspector
                                        .inspect(bot_id, server.clone(), signal.clone(), assert_active.clone())
                                        .await;
                                    // What the inspection says is why there is no source yet.
                                    inspected.and_then(|reason| Err(BotConnectorWatchError::unavailable(reason)))
                                };
                                if found.is_err() && signal.is_aborted() {
                                    return found.map(Ok);
                                }
                                if is_mail {
                                    assert_active().await?;
                                }
                                Ok(found)
                            }
                        })
                        .await;
                        let mut bindings: Vec<BotConnectorWatchBinding> = Vec::new();
                        let mut unavailable_reasons: Vec<String> = Vec::new();
                        for answer in answers {
                            match answer? {
                                Ok(found) => bindings.extend(found),
                                Err(error) => unavailable_reasons.push(error.message),
                            }
                        }
                        assert_active().await?;
                        if mail_servers.is_empty() && composio_servers.is_empty() {
                            unavailable_reasons
                                .push("Connect and allow an app in Settings → Connectors first.".to_owned());
                        }
                        if !calendar_available {
                            unavailable_reasons.push(
                                "Calendar watches await verified Composio account routing, schemas and read-response acceptance."
                                    .to_owned(),
                            );
                        }
                        Ok(ConnectorDiscoveryOutput { bindings, unavailable_reasons })
                    })
                })
            },
            with_port: {
                let mail = mail_host.clone();
                Arc::new(
                    move |bot_id: String,
                          binding: ImcpMailWatchBinding,
                          signal: AbortSignal,
                          action: aiden_bot_routine_events::connector_service::PortAction<
                        dyn aiden_bot_routine_events::connector_watch_imcp::ImcpWatchPort,
                        Vec<aiden_schedule::connector_trigger::ConnectorWatchItem>,
                    >| {
                        let mail = mail.clone();
                        Box::pin(async move { mail.with_port(&bot_id, &binding, signal, action).await })
                    },
                )
            },
            with_calendar_port: {
                let calendar = calendar_host.clone();
                Some(Arc::new(
                    move |bot_id: String,
                          binding: ComposioCalendarWatchBinding,
                          signal: AbortSignal,
                          action: aiden_bot_routine_events::connector_service::PortAction<
                        dyn aiden_bot_routine_events::connector_watch_composio::ComposioCalendarReadPort,
                        ConnectorWatchReading,
                    >| {
                        let calendar = calendar.clone();
                        Box::pin(async move { calendar.with_port(&bot_id, &binding, signal, action).await })
                    },
                ))
            },
            authorize: {
                let mail = mail_host.clone();
                let calendar = calendar_host.clone();
                Arc::new(move |bot_id: String, binding: BotConnectorWatchBinding, signal: Option<AbortSignal>| {
                    let mail = mail.clone();
                    let calendar = calendar.clone();
                    Box::pin(async move {
                        let signal = signal.unwrap_or_default();
                        if binding.is_calendar() {
                            let exact = composio_binding_of(&binding)?;
                            calendar.authorize(&bot_id, &exact, signal).await
                        } else {
                            let exact = imcp_binding_of(&binding)?;
                            mail.authorize(&bot_id, &exact, signal).await
                        }
                    })
                })
            },
            dispatcher: Arc::clone(&dispatcher_emit),
            changed: connector_changed,
            is_paused: {
                let is_paused = Arc::clone(&is_paused);
                Arc::new(move |bot_id: String| {
                    let is_paused = Arc::clone(&is_paused);
                    Box::pin(async move { Ok(is_paused(bot_id).await.unwrap_or(false)) })
                })
            },
            now: {
                let now = Arc::clone(&now_fn);
                Arc::new(move || now())
            },
            retain_source: deps.retain_source.clone(),
            with_bot_mutation: with_bot_mutation.clone(),
        }));
        connector_service_slot.set(Arc::clone(&connector_service));

        // Real watch coordinator (connector, URL, script), folder watches, dispatcher, webhook.
        let watches = create_bot_watches(BotWatchDependencies {
            routines: {
                let store = event_routines.clone();
                Arc::new(move || {
                    let store = store.clone();
                    Box::pin(async move { store.all().await })
                })
            },
            store: event_routines.clone(),
            check: {
                let connector = Arc::clone(&connector_service);
                let authority = Arc::clone(&url_authority);
                let home_path = Arc::clone(&home_path);
                let shell_authorize = Arc::clone(&shell_authorize);
                Arc::new(move |routine: BotEventRoutine, signal: AbortSignal| {
                    let connector = Arc::clone(&connector);
                    let authority = Arc::clone(&authority);
                    let home_path = Arc::clone(&home_path);
                    let shell_authorize = Arc::clone(&shell_authorize);
                    Box::pin(async move {
                        let aiden_bots::routine_trigger::BotRoutineTrigger::Watch { source, agent_proposed, .. } =
                            &routine.trigger
                        else {
                            return BotWatchCheck::failed("Not a watch.");
                        };
                        if matches!(source, aiden_bots::routine_trigger::BotWatchSource::Connector { .. }) {
                            return connector.check(routine, signal).await;
                        }
                        let source = source.clone();
                        let agent_proposed = *agent_proposed;
                        let bot_id = routine.bot_id.clone();
                        let routine_id = routine.id.clone();
                        let public_only = if let aiden_bots::routine_trigger::BotWatchSource::Url { url } = &source {
                            agent_proposed == Some(true)
                                || !authority.is_owner_approved(&bot_id, &routine_id, url).await
                        } else {
                            false
                        };
                        let fetch = public_only.then(|| {
                            public_only_watch_fetch(aiden_web::public_only::PublicOnlyFetch::new(
                                aiden_web::public_only::PublicOnlyFetchSurface::Bot,
                            ))
                        });
                        let home_for_check = Arc::clone(&home_path);
                        let authorize = {
                            let shell_authorize = Arc::clone(&shell_authorize);
                            let script_bot_id = bot_id.clone();
                            Arc::new(move || {
                                let shell_authorize = Arc::clone(&shell_authorize);
                                let bot_id = script_bot_id.clone();
                                Box::pin(async move { shell_authorize(&bot_id).await })
                                    as BoxFuture<'static, Result<BotWatchScriptGrant, String>>
                            })
                                as aiden_bot_routine_events::watch_sources::BotWatchScriptAuthorizer
                        };
                        check_bot_watch_source(
                            &source,
                            move || {
                                let home_for_check = Arc::clone(&home_for_check);
                                let bot_id = bot_id.clone();
                                Box::pin(async move { home_for_check(&bot_id).map_err(|error| error.to_string()) })
                            },
                            authorize,
                            fetch,
                            None,
                            Some(signal),
                        )
                        .await
                    })
                })
            },
            dispatcher: Arc::clone(&dispatcher_emit),
            authorize_dispatch: Some({
                let connector = Arc::clone(&connector_service);
                let shell_authorize = Arc::clone(&shell_authorize);
                Arc::new(move |routine: BotEventRoutine| {
                    let connector = Arc::clone(&connector);
                    let shell_authorize = Arc::clone(&shell_authorize);
                    Box::pin(async move {
                        match &routine.trigger {
                            aiden_bots::routine_trigger::BotRoutineTrigger::Watch {
                                source: aiden_bots::routine_trigger::BotWatchSource::Connector { .. },
                                ..
                            } => connector.authorize(routine).await,
                            aiden_bots::routine_trigger::BotRoutineTrigger::Watch {
                                source: aiden_bots::routine_trigger::BotWatchSource::Script { .. },
                                ..
                            } => match shell_authorize(&routine.bot_id).await {
                                Ok(BotWatchScriptGrant::Allowed { signal, release }) => {
                                    Ok(RunGrant::new(signal, move || release()))
                                }
                                Ok(BotWatchScriptGrant::Denied { error }) => Err(error),
                                Err(error) => Err(error),
                            },
                            _ => Ok(RunGrant::new(AbortSignal::new(), || {})),
                        }
                    })
                })
            }),
            is_paused: {
                let is_paused = Arc::clone(&is_paused);
                Arc::new(move |bot_id: String| {
                    let is_paused = Arc::clone(&is_paused);
                    Box::pin(async move { is_paused(bot_id).await.unwrap_or(false) })
                })
            },
            paused: {
                let raise_issue = Arc::clone(&raise_issue);
                Arc::new(move |routine: BotEventRoutine, error: String| {
                    let raise_issue = Arc::clone(&raise_issue);
                    Box::pin(async move {
                        raise_issue(BotIssueRaise {
                            bot_id: routine.bot_id.clone(),
                            kind: aiden_bots::issues::BotIssueKind::RoutinePaused,
                            dedupe_key: format!("watch_failed:{}", routine.id),
                            title: format!("Turned off {}", routine.name),
                            body: format!(
                                "Its watch couldn't continue: {error}. Check its source or access, then turn it back on."
                            ),
                            routine_id: Some(routine.id.clone()),
                            access: None,
                            actions: vec![],
                            quiet: false,
                        })
                    })
                })
            },
            recovered: {
                let resolve_issue = Arc::clone(&resolve_issue);
                Arc::new(move |routine: BotEventRoutine| {
                    let resolve_issue = Arc::clone(&resolve_issue);
                    Box::pin(async move {
                        drop(resolve_issue(
                            &routine.bot_id,
                            &format!("watch_failed:{}", routine.id),
                            BotIssueResolution::Fixed,
                        ));
                        Ok(())
                    })
                })
            },
            checked: Some({
                let signals = Arc::clone(&signals);
                Arc::new(move |routine: BotEventRoutine| {
                    (signals.on_changed)(&routine.bot_id);
                })
            }),
            now: {
                let now = Arc::clone(&now_fn);
                Arc::new(move || now())
            },
            set_timer: Arc::clone(&set_timer),
            on_error: Some(Arc::new(|error| eprintln!("bots: A Bot watch check did not finish: {error}"))),
        });

        let folders = create_bot_folder_watches(BotFolderWatchDependencies {
            routines: {
                let store = event_routines.clone();
                Arc::new(move || {
                    let store = store.clone();
                    Box::pin(async move { store.all().await })
                })
            },
            home_path: {
                let home_path = Arc::clone(&home_path);
                Arc::new(move |bot_id: String| {
                    let home_path = Arc::clone(&home_path);
                    Box::pin(async move { home_path(&bot_id) })
                })
            },
            watch: {
                let handle = handle.clone();
                Arc::new(move |folder, listener, on_error| spawn_folder_watcher(&handle, folder, listener, on_error))
            },
            dispatcher: Arc::clone(&dispatcher_emit),
            own_write: Some(Arc::new(|routine: &BotEventRoutine, path: &std::path::Path, since: i64| {
                aiden_bot_routine_events::own_writes::bot_own_writes().written_since(
                    &routine.bot_id,
                    &path.to_string_lossy(),
                    since,
                )
            })),
            stat: Some(Arc::new(|path: PathBuf| {
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        let meta = std::fs::metadata(&path).ok()?;
                        if !meta.is_file() {
                            return None;
                        }
                        #[cfg(unix)]
                        let mtime_ms = {
                            use std::os::unix::fs::MetadataExt as _;
                            meta.mtime() as f64 * 1_000.0 + meta.mtime_nsec() as f64 / 1_000_000.0
                        };
                        #[cfg(not(unix))]
                        let mtime_ms = meta
                            .modified()
                            .ok()
                            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                            .map_or(0.0, |duration| duration.as_millis() as f64);
                        Some(aiden_bot_routine_events::own_writes::BotFileFingerprint { mtime_ms, size: meta.len() })
                    })
                    .await
                    .ok()
                    .flatten()
                })
            })),
            refused: {
                let raise_issue = Arc::clone(&raise_issue);
                Arc::new(move |routine: BotEventRoutine| {
                    drop(raise_issue(BotIssueRaise {
                        bot_id: routine.bot_id.clone(),
                        kind: aiden_bots::issues::BotIssueKind::RoutineFailed,
                        dedupe_key: format!("event_folder:{}", routine.id),
                        title: format!("{} can't watch its folder", routine.name),
                        body: "Its folder is missing, outside the Bot's folder, or can't be watched. Edit the routine to pick another one."
                            .to_owned(),
                        routine_id: Some(routine.id.clone()),
                        access: None,
                        actions: vec![],
                        quiet: false,
                    }));
                })
            },
            accepted: Some({
                let resolve_issue = Arc::clone(&resolve_issue);
                Arc::new(move |routine: BotEventRoutine| {
                    drop(resolve_issue(
                        &routine.bot_id,
                        &format!("event_folder:{}", routine.id),
                        BotIssueResolution::Fixed,
                    ));
                })
            }),
            now: {
                let now = Arc::clone(&now_fn);
                Arc::new(move || now())
            },
            set_timer: Arc::clone(&set_timer),
            realpath: None,
        });
        folders_slot.set(folders.clone());

        let webhook = Arc::new(create_bot_webhook_handler(event_routines.clone(), Arc::clone(&dispatcher_emit), {
            let now = Arc::clone(&now_fn);
            Arc::new(move || now())
        }));

        let notifications = BotNotificationFeed::new(BotNotificationFeedDeps {
            log: BotDeliveryLog::new(
                {
                    let profile_dir = profile_dir.clone();
                    Arc::new(move || profile_dir.clone())
                },
                {
                    let now = Arc::clone(&now_fn);
                    Arc::new(move || now())
                },
            ),
            bot_name: {
                let bot_store = Arc::clone(&bot_store);
                Arc::new(move |bot_id: &str| {
                    bot_store.get(bot_id).map(|bot| bot.map(|b| b.name)).map_err(|error| error.to_string())
                })
            },
            issue_kind: deps.bots.clone().map(issue_kind),
            now: {
                let now = Arc::clone(&now_fn);
                Arc::new(move || now())
            },
        });

        {
            let catch_up_for_rx = Arc::clone(&catch_up);
            handle.spawn(async move {
                let mut rx = catch_up_rx;
                while let Some(bot_id) = rx.recv().await {
                    let catch_up = Arc::clone(&catch_up_for_rx);
                    drop(tokio::task::spawn_blocking(move || catch_up.catch_up(&bot_id)).await);
                }
            });
        }
        let host = Arc::new(Self {
            profile_dir: profile_dir.clone(),
            clock: Arc::clone(&clock),
            schedule_store: Arc::clone(&schedule_store),
            event_routines: event_routines.clone(),
            notes,
            url_authority,
            sessions,
            routine_core,
            routines,
            recovery,
            catch_up_trigger,
            wake_ups,
            runner,
            dispatcher,
            connector_service,
            calendar_check,
            watches,
            folders,
            webhook,
            notifications,
            signals,
            folders_slot,
            connector_service_slot,
            driver: Mutex::new(None),
            stopped: Arc::new(AtomicBool::new(false)),
            enabled,
            started: Arc::new(AtomicBool::new(false)),
        });
        register_host(&profile_dir, &host);
        Ok(host)
    }

    /// Build the production host from the running desktop app.
    pub fn from_app(app: &App) -> Result<Arc<Self>, String> {
        let deps = Self::app_deps(app)?;
        let enabled = deps.enabled;
        let host = Self::new(deps)?;
        if enabled {
            host.start();
        }
        Ok(host)
    }

    /// What the running app gives its host.
    pub fn app_deps(app: &App) -> Result<DesktopRoutineEventsDeps, String> {
        let runtime = Arc::clone(&app.services.bots.runtime);
        let handle = app_handle(app).ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let enabled = app.services.bots.capabilities.bots;
        let supported = matches!(app.env.platform, aiden_core::Platform::MacOs | aiden_core::Platform::Linux);
        let mail_available = cfg!(target_os = "macos");
        drop(aiden_bot_routine_events::connector_watch_startup::install_electron_connector_watch_transport(
            supported && enabled,
        ));

        let mcp = Arc::clone(&app.services.mcp);
        let configured_servers = {
            let mcp = Arc::clone(&mcp);
            Arc::new(move || mcp.configured_servers()) as Arc<dyn Fn() -> Vec<McpServer> + Send + Sync>
        };
        let existing_connector = {
            let mcp = Arc::clone(&mcp);
            Arc::new(move |server_id: &str| mcp.has_existing_connector(server_id))
                as Arc<dyn Fn(&str) -> bool + Send + Sync>
        };
        let secrets: Arc<dyn McpSecretStore> = crate::hosts::mcp_controls::mcp_secret_store(app);
        let approvals = Arc::clone(app.services.mcp.approvals());
        let environment = app.env.env_snapshot.clone();
        let with_client = production_with_connector_client(
            Arc::clone(&configured_servers),
            Arc::clone(&existing_connector),
            Some(Arc::clone(&secrets)),
            Some(Arc::clone(&approvals)),
            environment.clone(),
        );

        let stores = Arc::clone(&app.services.stores);
        let schedules_enabled = Arc::new(move || {
            let stores = Arc::clone(&stores);
            Box::pin(async move {
                let document = stores.settings.load().ok();
                let enabled = document
                    .as_ref()
                    .and_then(|doc| doc.get("settings"))
                    .and_then(|settings| settings.get("scheduledTasksEnabled"))
                    .and_then(JsonValue::as_bool)
                    != Some(false);
                Ok(enabled)
            }) as BoxFuture<'static, Result<bool, String>>
        }) as Arc<dyn Fn() -> BoxFuture<'static, Result<bool, String>> + Send + Sync>;
        let canonical_chat = {
            let app_service = runtime.app_service.clone();
            Arc::new(move |bot_id: &str| {
                let app_service = app_service.clone();
                let bot_id = bot_id.to_owned();
                Box::pin(async move {
                    app_service
                        .get_canonical_chat(&bot_id)
                        .map(|chat| chat.map(|chat| chat.id))
                        .map_err(|error| error.to_string())
                }) as BoxFuture<'static, Result<Option<String>, String>>
            }) as Arc<dyn Fn(&str) -> BoxFuture<'static, Result<Option<String>, String>> + Send + Sync>
        };
        let known_bot = {
            let bot_store = Arc::clone(&runtime.bot_store);
            Arc::new(move |bot_id: String| {
                let bot_store = Arc::clone(&bot_store);
                Box::pin(async move { Ok(bot_store.get(&bot_id).ok().flatten().is_some()) })
                    as BoxFuture<'static, Result<bool, String>>
            }) as Arc<dyn Fn(String) -> BoxFuture<'static, Result<bool, String>> + Send + Sync>
        };
        let is_paused = {
            let pause_store = Arc::clone(&runtime.pause_store);
            Arc::new(move |bot_id: String| {
                let pause_store = Arc::clone(&pause_store);
                Box::pin(async move { Ok(pause_store.get(&bot_id).ok().flatten().is_some()) })
                    as BoxFuture<'static, Result<bool, String>>
            }) as Arc<dyn Fn(String) -> BoxFuture<'static, Result<bool, String>> + Send + Sync>
        };
        let with_bot_mutation = {
            let gate = Arc::clone(&runtime.async_mutation_gate);
            Some(Arc::new(move |bot_id: String, work: BoxFuture<'static, ()>| {
                let gate = Arc::clone(&gate);
                Box::pin(async move {
                    gate.run(&bot_id, || work).await;
                    Ok(())
                }) as BoxFuture<'static, HostResult<()>>
            })
                as Arc<dyn Fn(String, BoxFuture<'static, ()>) -> BoxFuture<'static, HostResult<()>> + Send + Sync>)
        };
        let home_path = {
            let workspace = Arc::clone(&runtime.managed_workspace);
            Arc::new(move |bot_id: &str| {
                workspace
                    .resolve(bot_id)
                    .map(|resolution| PathBuf::from(resolution.home_path))
                    .map_err(|error| error.to_string())
            }) as Arc<dyn Fn(&str) -> Result<PathBuf, String> + Send + Sync>
        };
        let shell_authorize = {
            let authority = Arc::clone(&runtime.authority);
            let app_service = runtime.app_service.clone();
            Arc::new(move |bot_id: &str| {
                let authority = Arc::clone(&authority);
                let app_service = app_service.clone();
                let bot_id = bot_id.to_owned();
                Box::pin(async move {
                    let chat_id =
                        app_service.get_canonical_chat(&bot_id).map_err(|error| error.to_string())?.map(|chat| chat.id);
                    let Some(chat_id) = chat_id else {
                        return Ok(BotWatchScriptGrant::Denied {
                            error: "Open this Bot before running its watch script.".to_owned(),
                        });
                    };
                    let admitted =
                        authority.admit(DESKTOP_AUDIENCE_ID, &bot_id, &chat_id).map_err(|error| error.message)?;
                    if !admitted.authority.shell.enabled || admitted.signal.aborted() {
                        admitted.release();
                        return Ok(BotWatchScriptGrant::Denied {
                            error:
                                "This Bot's Shell access is off. Turn it on in Access settings to run its watch script."
                                    .to_owned(),
                        });
                    }
                    let admitted = Arc::new(admitted);
                    let release = Arc::clone(&admitted);
                    Ok(BotWatchScriptGrant::Allowed {
                        signal: AbortSignal::new(),
                        release: Arc::new(move || release.release()),
                    })
                }) as BoxFuture<'static, Result<BotWatchScriptGrant, String>>
            }) as Arc<dyn Fn(&str) -> BoxFuture<'static, Result<BotWatchScriptGrant, String>> + Send + Sync>
        };

        // The one Bot delivery funnel: quiet hours, the daily limit, and the desktop banner.
        let deliver_closure: Arc<dyn Fn(BotDeliveryInput) -> Result<BotDeliveryOutcome, String> + Send + Sync> = {
            let funnel = Arc::clone(&runtime.services.delivery_funnel);
            Arc::new(move |input| funnel.deliver(&input))
        };
        let routine_notifies = {
            let (store, handle) = (Arc::clone(&app.scheduled.schedule_store), handle.clone());
            Arc::new(move |task_id: &str| {
                let (store, task_id) = (Arc::clone(&store), task_id.to_owned());
                run_on_handle(&handle, async move { store.get(&task_id).await }).is_none_or(|task| task.notify)
            }) as Arc<dyn Fn(&str) -> bool + Send + Sync>
        };
        let issue_service = runtime.services.issues.clone();
        let raise_issue: Arc<dyn Fn(BotIssueRaise) -> Result<(), String> + Send + Sync> = {
            let service = issue_service.clone();
            Arc::new(move |input| service.raise(&input).map(drop))
        };
        let resolve_issue: ResolveIssueFn = {
            let service = issue_service.clone();
            Arc::new(move |bot_id, dedupe_key, resolution| service.resolve(bot_id, dedupe_key, resolution))
        };
        let on_changed = {
            let (ui, panel_changes) = (app.services.ui.clone(), runtime.panel_changes.clone());
            // An open panel shows its Bot's, and the Scheduled view lists every Bot's.
            Arc::new(move |bot_id: &str| {
                const PARTS: [BotPanelPart; 3] =
                    [BotPanelPart::Routines, BotPanelPart::EventRoutines, BotPanelPart::Watches];
                panel_changes.add(bot_id, &PARTS, None);
                let refresh = Box::new(crate::scheduled_ext::view::refresh_tasks);
                crate::schedule_runtime::send(&ui, crate::schedule_runtime::ScheduleUiEvent::View(refresh));
            }) as Arc<dyn Fn(&str) + Send + Sync>
        };
        let clock_for_deps = Arc::clone(&app.env.clock);
        Ok(DesktopRoutineEventsDeps {
            profile_dir: app.paths.user_data.clone(),
            clock: clock_for_deps,
            handle,
            bot_store: Arc::clone(&runtime.bot_store),
            capability_store: Arc::clone(&runtime.capability_store),
            schedule_store: Arc::clone(&runtime.schedule_store),
            event_routines: runtime.event_routines.clone(),
            sessions: Arc::new(DesktopBotSessionPort { sessions: runtime.sessions.clone() }),
            routine_models: Some(Arc::clone(&runtime.routine_models)),
            bots: Some(Arc::clone(&runtime)),
            routine_notifies,
            configured_servers,
            existing_connector,
            with_client,
            validate_presets: true,
            supported,
            mail_available,
            canonical_chat,
            schedules_enabled,
            source_selection_ids: Some(source_selection_ids(
                app.paths.user_data.join(aiden_bot_runtime::bot_app_adapters::BOT_SERVICE_DIRECTORY),
            )),
            retain_source: Some(retain_connector(&mcp)),
            known_bot,
            is_paused,
            with_bot_mutation,
            home_path,
            shell_authorize,
            raise_issue,
            resolve_issue,
            deliver: deliver_closure,
            on_changed,
            hooks: Some(app.hooks.clone()),
            secrets: Some(secrets),
            approvals: Some(approvals),
            environment,
            enabled,
        })
    }

    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    pub fn event_routines(&self) -> &BotEventRoutineStore {
        &self.event_routines
    }

    pub fn notes(&self) -> &BotRoutineNotesStore {
        &self.notes
    }

    pub fn url_watch_authority(&self) -> Arc<dyn BotUrlWatchAuthority> {
        Arc::clone(&self.url_authority)
    }

    pub fn wake_ups(&self) -> &BotWakeUps {
        &self.wake_ups
    }

    pub fn routines(&self) -> &BotRoutineService {
        &self.routines
    }

    pub fn recovery(&self) -> Arc<BotRoutineRecovery> {
        Arc::clone(&self.recovery)
    }

    pub fn notifications(&self) -> &BotNotificationFeed {
        &self.notifications
    }

    /// `validateCalendarConnectorExecution`: an accepted Calendar watch may read only through the
    /// exact account it was accepted with.
    pub async fn validate_calendar_execution(
        &self,
        bot_id: &str,
        binding: &BotConnectorWatchBinding,
        signal: AbortSignal,
        admission: Option<BotRuntimeAuthorityAdmission>,
    ) -> Result<(), String> {
        (self.calendar_check)(bot_id.to_owned(), binding.clone(), signal, admission).await
    }

    pub fn connector_watches(&self) -> Arc<BotConnectorWatchService> {
        Arc::clone(&self.connector_service)
    }

    pub fn webhook_handler(&self) -> Arc<BotWebhookHandler> {
        Arc::clone(&self.webhook)
    }

    pub fn dispatcher(&self) -> BotRoutineEventDispatcher {
        self.dispatcher.clone()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn schedule_core(&self) -> &ScheduleServiceCore {
        &self.routine_core
    }

    /// Run one `wake_up` tool call through the real [`BotWakeUps`] store.
    pub fn execute_wake_up_tool(
        &self,
        bot_id: &str,
        params: &serde_json::Value,
        append_chip: impl FnMut(&str, serde_json::Value) -> Result<(), String>,
    ) -> Result<WakeUpToolOutput, String> {
        execute_wake_up_tool(bot_id, &self.wake_ups, params, append_chip)
    }

    /// Run one `routine_notes` tool call through the real [`BotRoutineNotesStore`].
    pub fn execute_routine_notes_tool(
        &self,
        bot_id: &str,
        routine_id: Option<&str>,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.notes.execute_tool(bot_id, routine_id, args)
    }

    pub fn routine_notes_prompt(&self, bot_id: &str, routine_id: &str) -> Result<String, String> {
        self.notes.render(bot_id, routine_id)
    }

    pub fn notification_feed(
        &self,
        since_ms: Option<i64>,
        options: BotNotificationFeedOptions,
    ) -> Result<aiden_bots::routine_notifications::BotRoutineNotificationList, String> {
        self.notifications.list(since_ms, options)
    }

    /// Emit one event for a routine through the real dispatcher.
    pub async fn emit_event(
        &self,
        bot_id: &str,
        routine_id: &str,
        event: BotRoutineEvent,
    ) -> Result<BotRoutineEventOutcome, String> {
        self.dispatcher.emit(bot_id, routine_id, event).await
    }

    pub async fn handle_webhook(&self, request: BotWebhookRequest) -> Result<BotWebhookResponse, String> {
        self.webhook.handle(request).await
    }

    pub async fn discover_connector_sources(
        &self,
        bot_id: &str,
    ) -> HostResult<aiden_bot_routine_events::connector_types::BotConnectorWatchSourceList> {
        self.connector_service.discover_sources(bot_id, None).await
    }

    pub async fn rearm(&self) {
        let rows = self.event_routines.all().await.unwrap_or_default();
        self.connector_service.rearm_sources(&rows);
        if let Err(error) = self.folders.rearm().await {
            eprintln!("bots: Could not arm Bot folder watches: {error}");
        }
        if let Err(error) = self.watches.rearm().await {
            eprintln!("bots: Could not arm Bot watch checks: {error}");
        }
        if let Err(error) = self.dispatcher.rearm(rows).await {
            eprintln!("bots: Could not resume Bot event receipts: {error}");
        }
    }

    pub fn changed(&self, bot_id: &str) {
        (self.signals.on_changed)(bot_id);
        self.signals.rearm.notify_one();
    }

    pub fn start(self: &Arc<Self>) {
        if !self.enabled || self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let host = Arc::clone(self);
        let join = std::thread::Builder::new().name("aiden-bots-routines".to_owned()).spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                return;
            };
            runtime.block_on(async move { host.drive().await });
        });
        match join {
            Ok(join) => *locked(&self.driver) = Some(join),
            Err(error) => eprintln!("bots: The Bot routine driver could not start: {error}"),
        }
    }

    pub fn shutdown(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.signals.rearm.notify_one();
        if let Some(driver) = locked(&self.driver).take() {
            drop(driver.join());
        }
        self.connector_service.suspend();
        self.folders.dispose();
        self.watches.dispose();
        self.dispatcher.dispose();
        self.runner.abort_all();
        self.folders_slot.clear();
        self.connector_service_slot.clear();
    }

    async fn drive(self: Arc<Self>) {
        self.dispatcher.resume();
        self.watches.resume();
        self.connector_service.resume();
        self.rearm().await;
        // Accepted fires left over from a crash are replayed from their durable receipts.
        let replays = Arc::new(Mutex::new(PendingFireReplays::default()));
        self.replay_claimed_fires(&replays).await;
        let mut last_rearm = self.clock.now_ms();
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            // A changed routine is watched, or let go, at once (`rearmBotEventRoutines`).
            let changed = tokio::select! {
                _ = tick.tick() => false,
                _ = self.signals.rearm.notified() => true,
            };
            if self.stopped.load(Ordering::SeqCst) {
                break;
            }
            if changed || self.clock.now_ms() - last_rearm >= 300_000 {
                self.rearm().await;
                last_rearm = self.clock.now_ms();
            }
            self.fire_due_routines().await;
            self.replay_claimed_fires(&replays).await;
            self.observe_session_states().await;
        }
    }

    async fn fire_due_routines(&self) {
        if !self.enabled {
            return;
        }
        let now = self.clock.now_ms();
        let tasks = self.schedule_store.list();
        for task in tasks {
            if task.bot_id.is_none() {
                continue;
            }
            if task.enabled
                && let Some(due) = task.next_run_at
                && due <= now
                && !self.routine_core.is_running(&task.id)
            {
                let core = self.routine_core.clone();
                let task = task.clone();
                drop(
                    tokio::task::spawn_blocking(move || {
                        let run = core.fire_due(&task, due);
                        if let Err(error) = run {
                            eprintln!("bots: A Bot routine did not run: {error}");
                        }
                    })
                    .await,
                );
            }
        }
    }

    /// Queued retries that came due, and fires whose outcome is still unknown.
    async fn replay_claimed_fires(&self, replays: &Arc<Mutex<PendingFireReplays>>) {
        if !self.enabled {
            return;
        }
        let (core, replays) = (self.routine_core.clone(), Arc::clone(replays));
        drop(tokio::task::spawn_blocking(move || drop(core.replay_due(&mut locked(&replays)))).await);
    }

    async fn observe_session_states(&self) {
        let mut bots_with_routines: HashSet<String> = HashSet::new();
        for task in self.schedule_store.list() {
            if let Some(bot_id) = task.bot_id {
                bots_with_routines.insert(bot_id);
            }
        }
        if let Ok(routines) = self.event_routines.all().await {
            for routine in routines {
                bots_with_routines.insert(routine.bot_id);
            }
        }
        for bot_id in bots_with_routines {
            if let Ok(state) = self.sessions.routine_state(&SessionSlot::main(bot_id.as_str())).await {
                self.catch_up_trigger.on_state(&bot_id, routine_session_state_kind(&state));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shared profile registry and production ports for handlers/remote
// ---------------------------------------------------------------------------

static HOSTS: std::sync::LazyLock<Mutex<HashMap<PathBuf, Weak<DesktopBotEventRoutinesHost>>>> =
    std::sync::LazyLock::new(Default::default);
static TASK_TRIGGERS: std::sync::LazyLock<Mutex<HashMap<PathBuf, Weak<ScheduledTaskTriggers>>>> =
    std::sync::LazyLock::new(Default::default);

fn register_host(profile_dir: &Path, host: &Arc<DesktopBotEventRoutinesHost>) {
    locked(&HOSTS).insert(profile_dir.to_path_buf(), Arc::downgrade(host));
}

/// The live Bot routine host for a profile, if the app started one.
pub fn host_for_profile(profile_dir: &Path) -> Option<Arc<DesktopBotEventRoutinesHost>> {
    let weak = locked(&HOSTS).get(profile_dir).cloned()?;
    weak.upgrade()
}

/// Records the running task trigger book for the remote task-link webhook port.
fn register_task_webhook_triggers(profile_dir: &Path, triggers: &Arc<ScheduledTaskTriggers>) {
    locked(&TASK_TRIGGERS).insert(profile_dir.to_path_buf(), Arc::downgrade(triggers));
}

/// Build the production host once for `app` (called from `hosts/scheduled.rs` at launch).
pub fn ensure_desktop_bot_routines(app: &mut App) -> Option<Arc<DesktopBotEventRoutinesHost>> {
    if let Some(scheduler) = app.scheduled.runtime.scheduler.as_ref() {
        register_task_webhook_triggers(&app.paths.user_data, &scheduler.triggers);
    }
    if let Some(existing) = host_for_profile(&app.paths.user_data) {
        app.scheduled.bot_routines = Some(Arc::clone(&existing));
        return Some(existing);
    }
    match DesktopBotEventRoutinesHost::from_app(app) {
        Ok(host) => {
            app.scheduled.bot_routines = Some(Arc::clone(&host));
            Some(host)
        }
        Err(error) => {
            eprintln!("bots: Bot routines are unavailable: {error}");
            None
        }
    }
}

/// The `bots:eventRoutines:*` host port for `bots/handlers.rs`'s `with_event_routines`.
pub struct DesktopBotEventRoutinesHandlerPort {
    runtime: Arc<DesktopBotRuntime>,
    ui: UiSender,
}

impl DesktopBotEventRoutinesHandlerPort {
    pub fn new(runtime: &Arc<DesktopBotRuntime>, ui: UiSender) -> Self {
        Self { runtime: Arc::clone(runtime), ui }
    }
}

#[async_trait]
impl BotEventRoutineHostPort for DesktopBotEventRoutinesHandlerPort {
    async fn link_for(&self, token: &str) -> Result<Option<String>, String> {
        Ok(self.runtime.routine_webhook_link(token))
    }

    fn changed(&self, bot_id: &str) {
        if let Some(host) = host_for_profile(&self.runtime.profile_dir) {
            host.changed(bot_id);
        }
        self.ui.wake();
    }
}

/// The `BotRoutineWebhook` port for `bots/remote.rs` (`POST /hooks/bot-routines/:token`): answers
/// through the real webhook handler once `hosts/scheduled.rs` started the host, and 404 before.
pub struct DesktopRoutineWebhookPort {
    profile_dir: PathBuf,
}

impl DesktopRoutineWebhookPort {
    pub fn new(profile_dir: PathBuf) -> Self {
        Self { profile_dir }
    }

    pub fn for_runtime(runtime: &Arc<DesktopBotRuntime>) -> Self {
        Self::new(runtime.profile_dir.clone())
    }
}

impl BotRoutineWebhook for DesktopRoutineWebhookPort {
    fn call(&self, call: BotRoutineWebhookCall) -> BoxFut<'_, u16> {
        let profile_dir = self.profile_dir.clone();
        Box::pin(async move {
            let Some(host) = host_for_profile(&profile_dir) else {
                return 404;
            };
            let request = BotWebhookRequest { token: call.token, content_type: call.content_type, body: call.body };
            match host.webhook.handle(request).await {
                Ok(response) => response.status,
                Err(_) => 500,
            }
        })
    }
}

/// The `TaskTriggerWebhook` port for `bots/remote.rs` (`POST /hooks/tasks/:token`), delegating to
/// the desktop scheduler's real `ScheduledTaskTriggers` link webhook.
pub struct DesktopTaskWebhookPort {
    profile_dir: Option<PathBuf>,
    triggers: Option<Arc<ScheduledTaskTriggers>>,
}

impl DesktopTaskWebhookPort {
    pub fn for_profile(profile_dir: PathBuf) -> Self {
        Self { profile_dir: Some(profile_dir), triggers: None }
    }

    pub fn from_triggers(triggers: Arc<ScheduledTaskTriggers>) -> Self {
        Self { profile_dir: None, triggers: Some(triggers) }
    }

    fn triggers(&self) -> Option<Arc<ScheduledTaskTriggers>> {
        self.triggers.clone().or_else(|| {
            let profile_dir = self.profile_dir.as_ref()?;
            locked(&TASK_TRIGGERS).get(profile_dir)?.upgrade()
        })
    }
}

impl TaskTriggerWebhook for DesktopTaskWebhookPort {
    fn admit<'a>(&'a self, token: &'a str, content_type: Option<&'a str>) -> BoxFut<'a, TaskTriggerAdmission> {
        let triggers = self.triggers();
        Box::pin(async move {
            let Some(triggers) = triggers else {
                return TaskTriggerAdmission::Refused(404);
            };
            match triggers.admit(token, content_type).await {
                aiden_schedule::link_trigger::LinkAdmission::Status(status) => TaskTriggerAdmission::Refused(status),
                aiden_schedule::link_trigger::LinkAdmission::Accepted { admission, signature_header } => {
                    TaskTriggerAdmission::Admitted { admission: Some(admission), signature_header }
                }
            }
        })
    }

    fn too_large<'a>(&'a self, token: &'a str, admission: Option<&'a str>) -> BoxFut<'a, u16> {
        let triggers = self.triggers();
        Box::pin(async move {
            match triggers {
                Some(triggers) => triggers.too_large(token, admission).await,
                None => 404,
            }
        })
    }

    fn deliver(&self, delivery: TaskTriggerDelivery) -> BoxFut<'_, u16> {
        let triggers = self.triggers();
        Box::pin(async move {
            let Some(triggers) = triggers else {
                return 404;
            };
            triggers
                .deliver(
                    &delivery.token,
                    delivery.admission.as_deref(),
                    delivery.content_type.as_deref(),
                    delivery.signature.as_deref(),
                    &delivery.body,
                )
                .await
        })
    }
}

/// The phone notification feed port (`GET /bots/routine-notifications`) over the real
/// [`BotNotificationFeed`] and delivery log.
pub struct DesktopRoutineNotificationsPort {
    profile_dir: PathBuf,
}

impl DesktopRoutineNotificationsPort {
    pub fn new(profile_dir: PathBuf) -> Self {
        Self { profile_dir }
    }

    pub fn for_runtime(runtime: &Arc<DesktopBotRuntime>) -> Self {
        Self::new(runtime.profile_dir.clone())
    }
}

impl RoutineNotificationsPort for DesktopRoutineNotificationsPort {
    fn list(
        &self,
        since_ms: Option<i64>,
        options: NotificationOptions,
    ) -> BoxFut<'static, Result<aiden_json::Value, HostError>> {
        let profile_dir = self.profile_dir.clone();
        Box::pin(async move {
            let Some(host) = host_for_profile(&profile_dir) else {
                return Ok(aiden_json::json!({ "notifications": [], "now": "" }));
            };
            let feed_options = BotNotificationFeedOptions {
                issues: options.issues,
                peers: options.peers,
                messaging: options.messaging,
                access_requests: options.access_requests,
            };
            let listed = host.notifications.list(since_ms, feed_options).map_err(HostError::msg)?;
            let text = serde_json::to_string(&listed).map_err(|error| HostError::msg(error.to_string()))?;
            aiden_json::parse(&text).map_err(|error| HostError::msg(error.to_string()))
        })
    }
}

#[cfg(test)]
mod tests {
    mod connector_discovery;

    use aiden_bot_runtime::bot_session_service::BotSendResult;

    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    use aiden_bot_routine_events::connector_types::BotConnectorWatchSourceList;
    use aiden_bot_routine_events::store::{BotEventRoutineStoreOptions, create_bot_event_routine_store};
    use aiden_bots::bot_store::BotStoreOptions;
    use aiden_bots::capability::bindings::create_bot_capability_opaque_id_mint;
    use aiden_bots::capability::catalog_core::build_bot_capability_catalog_snapshot_from_value;
    use aiden_bots::capability::shared::BOT_FULL_ACCESS_NOTICE_VERSION;
    use aiden_bots::capability::store::{
        BotCapabilityStoreOptions, StoreCreateBotPolicyInput, StoreCreateChatPolicyInput,
    };
    use aiden_bots::delivery::{BotDeliveryAppendInput, BotDeliveryClass, BotDeliveryRow};
    use aiden_bots::mcp_inventory::BotMcpRemoteTool;
    use aiden_bots::open_work::host_origin::bot_routine_task_id_of;
    use aiden_bots::routine_notifications::BotRoutineNotificationList;
    use aiden_bots::scheduled_routines::BotRoutineCreateInput;
    use aiden_bots::types::BotCreateInput;
    use aiden_mcp::fetch_policy::{McpFetchPolicy, McpFetchPolicyOptions, SystemFetch};
    use aiden_mcp::http_transport::McpHttpTransport;
    use aiden_mcp::presets::preset_secret_id;
    use aiden_mcp::server::McpTransport;
    use tempfile::TempDir;

    type MockOnCall = Arc<dyn Fn(&str, &serde_json::Value) -> serde_json::Value + Send + Sync>;

    struct TestSession {
        state: Mutex<RuntimeSessionState>,
        reply: Mutex<String>,
        can_retry: AtomicBool,
        sent: Mutex<Vec<String>>,
        submissions: Mutex<HashMap<(SessionSlot, String), String>>,
        counter: AtomicUsize,
    }

    impl TestSession {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(RuntimeSessionState::Idle),
                reply: Mutex::new("Routine finished.".to_owned()),
                can_retry: AtomicBool::new(false),
                sent: Mutex::new(Vec::new()),
                submissions: Mutex::new(HashMap::new()),
                counter: AtomicUsize::new(0),
            })
        }

        fn sent(&self) -> Vec<String> {
            locked(&self.sent).clone()
        }
    }

    #[async_trait]
    impl DesktopRoutineSessionPort for TestSession {
        async fn routine_state(&self, _slot: &SessionSlot) -> Result<RuntimeSessionState, String> {
            Ok(locked(&self.state).clone())
        }

        async fn try_send(&self, bot_id: &str, input: BotSendInput) -> Result<BotSendResult, BotSessionFailure> {
            locked(&self.sent).push(input.text);
            let n = self.counter.fetch_add(1, Ordering::SeqCst);
            let id = format!("sub-{n}");
            let slot = SessionSlot::of(bot_id, input.routine_id.as_deref());
            if let Some(request_id) = input.request_id {
                locked(&self.submissions).insert((slot, request_id), id.clone());
            }
            Ok(BotSendResult { submission_id: id, deduped: false })
        }

        async fn reply_outcome(
            &self,
            _slot: &SessionSlot,
            _submission_id: &str,
            _signal: BotSignal,
        ) -> Result<BotReplyOutcome, String> {
            Ok(BotReplyOutcome::Completed { text: locked(&self.reply).clone() })
        }

        async fn mark_silent(&self, _slot: &SessionSlot, _submission_id: &str) -> Result<(), String> {
            Ok(())
        }

        async fn append_routine_report(&self, _bot_id: &str, _report: BotRoutineReport) -> Result<(), String> {
            Ok(())
        }

        async fn submission_for_request(&self, slot: &SessionSlot, request_id: &str) -> Result<Option<String>, String> {
            Ok(locked(&self.submissions).get(&(slot.clone(), request_id.to_owned())).cloned())
        }

        async fn filed_routine_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String> {
            let own = bot_routine_task_id_of(request_id).map(|routine| SessionSlot::of(bot_id, Some(routine)));
            let known = own.and_then(|own| locked(&self.submissions).get(&(own, request_id.to_owned())).cloned());
            Ok(known.map_or(BotRoutineFiled::Nowhere, |submission_id| BotRoutineFiled::Running { submission_id }))
        }

        async fn can_retry_routine_request(&self, _bot_id: &str, _request_id: &str) -> bool {
            self.can_retry.load(Ordering::SeqCst)
        }
    }

    struct Fixture {
        _tmp: TempDir,
        profile_dir: PathBuf,
        bot_id: String,
        bot_store: Arc<BotStore>,
        schedule_store: Arc<BotScheduleStore>,
        event_routines: BotEventRoutineStore,
    }

    fn make_bot(dir: &Path) -> Arc<BotStore> {
        Arc::new(BotStore::new(BotStoreOptions::new({
            let dir = dir.to_path_buf();
            move || dir.clone()
        })))
    }

    fn create_test_bot(bot_store: &BotStore) -> aiden_bots::types::BotDefinition {
        bot_store
            .create(&BotCreateInput {
                name: "Chef".to_owned(),
                description: None,
                instructions: "Be concise and helpful.".to_owned(),
                avatar: Default::default(),
            })
            .expect("test Bot")
    }

    fn make_event_routines(profile_dir: &Path) -> BotEventRoutineStore {
        create_bot_event_routine_store(BotEventRoutineStoreOptions {
            profile_dir: Arc::new({
                let profile_dir = profile_dir.to_path_buf();
                move || profile_dir.clone()
            }),
            now: Some(Arc::new(|| 1_700_000_000_000)),
            url_watch_authority: None,
        })
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile_dir = tmp.path().to_path_buf();
        let bot_store = make_bot(&profile_dir);
        let bot = create_test_bot(&bot_store);
        let directory = aiden_bots::issues::store::bot_directory_name(&bot.id).expect("bot dir");
        std::fs::create_dir_all(profile_dir.join("bots").join(directory)).expect("bot dir");
        let schedule_store = Arc::new(BotScheduleStore::memory(None));
        let event_routines = make_event_routines(&profile_dir);
        Fixture { _tmp: tmp, profile_dir, bot_id: bot.id, bot_store, schedule_store, event_routines }
    }

    fn capability_store(dir: &Path) -> Arc<BotCapabilityStore> {
        let root = dir.to_path_buf();
        Arc::new(BotCapabilityStore::new(BotCapabilityStoreOptions::new(move || root.clone())))
    }

    fn simple_deps(
        fixture: &Fixture,
        sessions: Arc<dyn DesktopRoutineSessionPort>,
        capability_store: Arc<BotCapabilityStore>,
        delivered: Arc<Mutex<Vec<BotDeliveryInput>>>,
        raised: Arc<Mutex<Vec<BotIssueRaise>>>,
    ) -> DesktopRoutineEventsDeps {
        let bot_store = Arc::clone(&fixture.bot_store);
        let profile_dir = fixture.profile_dir.clone();
        let deliver: Arc<dyn Fn(BotDeliveryInput) -> Result<BotDeliveryOutcome, String> + Send + Sync> =
            Arc::new(move |input| {
                locked(&delivered).push(input);
                Ok(BotDeliveryOutcome::Sent)
            });
        let raise_issue: Arc<dyn Fn(BotIssueRaise) -> Result<(), String> + Send + Sync> = Arc::new(move |input| {
            locked(&raised).push(input);
            Ok(())
        });
        let resolve_issue: ResolveIssueFn = Arc::new(|_bot_id, _key, _resolution| Ok(false));
        DesktopRoutineEventsDeps {
            profile_dir: profile_dir.clone(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            handle: tokio::runtime::Handle::current(),
            bot_store: Arc::clone(&bot_store),
            capability_store,
            schedule_store: Arc::clone(&fixture.schedule_store),
            event_routines: fixture.event_routines.clone(),
            sessions,
            routine_models: None,
            bots: None,
            routine_notifies: Arc::new(|_| true),
            configured_servers: Arc::new(Vec::new),
            existing_connector: Arc::new(|_| false),
            with_client: Arc::new(|_server, _signal, _foreground, _action| {
                Box::pin(async { Err(BotConnectorWatchError::unavailable("no connector in test")) })
            }),
            validate_presets: false,
            supported: true,
            mail_available: false,
            canonical_chat: Arc::new(|_| Box::pin(async { Ok(Some("chat-test".to_owned())) })),
            schedules_enabled: Arc::new(|| Box::pin(async { Ok(true) })),
            source_selection_ids: None,
            retain_source: None,
            known_bot: Arc::new(move |bot_id: String| {
                let store = Arc::clone(&bot_store);
                Box::pin(async move { Ok(store.get(&bot_id).ok().flatten().is_some()) })
            }),
            is_paused: Arc::new(|_| Box::pin(async { Ok(false) })),
            with_bot_mutation: None,
            home_path: Arc::new({
                let dir = profile_dir.join("home");
                move |_| {
                    std::fs::create_dir_all(&dir).expect("home dir");
                    Ok(dir.clone())
                }
            }),
            shell_authorize: Arc::new(|_| {
                Box::pin(async { Ok(BotWatchScriptGrant::Denied { error: "No Shell in tests.".to_owned() }) })
            }),
            raise_issue,
            resolve_issue,
            deliver,
            on_changed: Arc::new(|_| {}),
            hooks: None,
            secrets: None,
            approvals: None,
            environment: EnvSnapshot::empty(),
            enabled: true,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_event_dispatch_runs_through_real_store_dispatcher_runner_and_executor() {
        let fixture = fixture();
        let sessions = TestSession::new();
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let raised = Arc::new(Mutex::new(Vec::new()));
        let store = fixture.event_routines.clone();
        let host = DesktopBotEventRoutinesHost::new(simple_deps(
            &fixture,
            Arc::clone(&sessions) as Arc<dyn DesktopRoutineSessionPort>,
            capability_store(&fixture.profile_dir),
            Arc::clone(&delivered),
            raised,
        ))
        .expect("host");
        let created = store
            .create(
                &fixture.bot_id,
                aiden_bot_routine_events::store::BotEventRoutineCreateInput {
                    id: None,
                    name: "Webhook routine".to_owned(),
                    prompt: "Summarize the payload.".to_owned(),
                    trigger: serde_json::json!({ "kind": "webhook" }),
                    enabled: None,
                    connector: None,
                    source_proposal_id: None,
                },
                None,
                None,
            )
            .await
            .expect("create routine");
        let _ = &created;
        // A note kept by the routine shows up in the message the executor submits.
        let _ = host.notes().set(&fixture.bot_id, &created.routine.id, "last", "reported 1 item").expect("note");
        let outcome = host
            .emit_event(&fixture.bot_id, &created.routine.id, BotRoutineEvent::simple("evt-1", "hello world"))
            .await
            .expect("dispatch");
        assert_eq!(outcome, BotRoutineEventOutcome::Queued);
        for _ in 0..200 {
            let runs = fixture.schedule_store.runs(&created.routine.id);
            if !runs.is_empty() && !locked(&delivered).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let runs = fixture.schedule_store.runs(&created.routine.id);
        assert_eq!(runs.first().map(|run| run.result.as_str()), Some("success"));
        let sent = sessions.sent();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].contains("Notes you kept from earlier runs of this routine"), "{}", sent[0]);
        assert!(sent[0].contains("reported 1 item"));
        let deliveries = locked(&delivered);
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].title, "Webhook routine");
        // Routine notes tool executes against the real store too.
        let tool = host
            .execute_routine_notes_tool(
                &fixture.bot_id,
                Some(&created.routine.id),
                &serde_json::json!({"action":"set","key":"next","value":"check mail"}),
            )
            .expect("notes tool");
        assert_eq!(tool.get("ok").and_then(serde_json::Value::as_bool), Some(true));
        assert!(host.routine_notes_prompt(&fixture.bot_id, &created.routine.id).unwrap().contains("check mail"));
        host.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_wake_ups_notes_recovery_and_notifications_are_real() {
        let fixture = fixture();
        let sessions = TestSession::new();
        sessions.can_retry.store(true, Ordering::SeqCst);
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let raised = Arc::new(Mutex::new(Vec::new()));
        let host = DesktopBotEventRoutinesHost::new(simple_deps(
            &fixture,
            Arc::clone(&sessions) as Arc<dyn DesktopRoutineSessionPort>,
            capability_store(&fixture.profile_dir),
            Arc::clone(&delivered),
            Arc::clone(&raised),
        ))
        .expect("host");
        // Wake-up tool sets a real one-time routine.
        let set = host
            .execute_wake_up_tool(
                &fixture.bot_id,
                &serde_json::json!({ "action": "set", "in_minutes": 5, "note": "check the oven" }),
                |_kind, _data| Ok(()),
            )
            .expect("wake-up tool");
        assert!(!set.is_error, "{}", set.body);
        let pending = host.wake_ups().pending(&fixture.bot_id);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].note, "check the oven");
        let task = fixture.schedule_store.get(&pending[0].id).expect("wake-up task");
        assert!(task.wake_up.is_some());
        let cancelled = host
            .execute_wake_up_tool(
                &fixture.bot_id,
                &serde_json::json!({ "action": "cancel", "id": pending[0].id }),
                |_kind, _data| Ok(()),
            )
            .expect("wake-up cancel");
        assert!(!cancelled.is_error, "{}", cancelled.body);
        assert!(host.wake_ups().pending(&fixture.bot_id).is_empty());

        // Real routine service creates a routine; recovery queues a transient retry and auto-pauses
        // after three consecutive non-retryable failures.
        let routine = host
            .routines()
            .create(BotRoutineCreateInput {
                bot_id: fixture.bot_id.clone(),
                name: "Morning brief".to_owned(),
                schedule: aiden_bots::scheduled_routines::BotRoutineSchedule::Daily { time: "09:00".to_owned() },
                prompt: "Summarize.".to_owned(),
                timezone: Some("UTC".to_owned()),
                source_proposal_id: None,
                wake_up: None,
                enabled: None,
            })
            .expect("routine");
        let scheduled = fixture.schedule_store.get(&routine.id).expect("scheduled task");
        let recovery_task = RecoveryScheduledTask {
            id: scheduled.id.clone(),
            bot_id: scheduled.bot_id.clone(),
            name: Some(scheduled.name.clone()),
            enabled: true,
            enabled_at: Some(0),
            next_run_at: scheduled.next_run_at,
            is_once: false,
        };
        let transient = RecoveryScheduledRun {
            id: format!("routine:{}:1000", scheduled.id),
            task_id: scheduled.id.clone(),
            started_at: 1_000,
            finished_at: 2_000,
            result: "error".to_owned(),
            output: String::new(),
            error: Some("The AI service wasn't reachable.".to_owned()),
            failure: Some(aiden_bots::health::BotRoutineFailure {
                kind: aiden_bots::health::BotRoutineFailureKind::Temporary,
                code: "temporary".to_owned(),
                detail: None,
                tool_name: None,
            }),
            claim_check: None,
        };
        let queued = host
            .recovery()
            .after_run(&recovery_task, &transient, &RecoveryRunTrigger::Automatic { fire_time: 1_000 })
            .expect("recovery");
        assert!(queued, "transient failure queues a durable retry");
        assert!(
            fixture.schedule_store.get(&scheduled.id).is_some_and(|task| !task.pending_routine_fires.is_empty()),
            "retry receipt was saved on the task"
        );

        // Three consecutive person-fixable failures auto-pause the routine and raise a card.
        let model_setup = aiden_bots::health::BotRoutineFailure {
            kind: aiden_bots::health::BotRoutineFailureKind::ModelSetup,
            code: "model_unavailable".to_owned(),
            detail: None,
            tool_name: None,
        };
        for index in 0..3 {
            let run = RecoveryScheduledRun {
                id: format!("routine:{}:{}", scheduled.id, index + 10),
                task_id: scheduled.id.clone(),
                started_at: 10 + index,
                finished_at: 20 + index,
                result: "error".to_owned(),
                output: String::new(),
                error: Some("Model unavailable".to_owned()),
                failure: Some(model_setup.clone()),
                claim_check: None,
            };
            drop(fixture.schedule_store.record_run(ScheduledRun {
                id: run.id.clone(),
                task_id: scheduled.id.clone(),
                chat_id: None,
                started_at: run.started_at,
                finished_at: run.finished_at,
                routine_timing: None,
                result: "error".to_owned(),
                reason: None,
                output: String::new(),
                error: Some("Model unavailable".to_owned()),
                failure: Some(model_setup.clone()),
                claim_check: None,
                fingerprint: None,
            }));
            drop(host.recovery().after_run(
                &recovery_task,
                &run,
                &RecoveryRunTrigger::Automatic { fire_time: run.started_at },
            ));
        }
        let paused = fixture.schedule_store.get(&scheduled.id).expect("task");
        assert!(!paused.enabled, "three failures auto-pause the routine");
        assert!(
            locked(&raised).iter().any(|issue| issue.kind == aiden_bots::issues::BotIssueKind::RoutinePaused),
            "a paused issue was raised"
        );

        // Notes store + notification feed execute real production code.
        let _ = host.notes().set(&fixture.bot_id, &scheduled.id, "key", "value").expect("notes");
        assert!(host.routine_notes_prompt(&fixture.bot_id, &scheduled.id).unwrap().contains("value"));
        let feed: BotRoutineNotificationList =
            host.notification_feed(None, BotNotificationFeedOptions::default()).expect("notification feed");
        assert!(feed.notifications.is_empty());
        let delivery_log = BotDeliveryLog::new(
            {
                let profile_dir = fixture.profile_dir.clone();
                Arc::new(move || profile_dir.clone())
            },
            Arc::new(|| 1_700_000_000_000),
        );
        let (_, inserted) = delivery_log
            .append(
                BotDeliveryAppendInput {
                    row: BotDeliveryRow {
                        bot_id: fixture.bot_id.clone(),
                        class: BotDeliveryClass::RoutineResult,
                        dedupe_key: "run-notify".to_owned(),
                        title: "Morning brief".to_owned(),
                        body: "All good".to_owned(),
                        routine_id: Some(scheduled.id.clone()),
                        request_id: Some("run-notify".to_owned()),
                        status: "succeeded".to_owned(),
                        created_at: 1_700_000_000_000,
                        deliver_after: 1_700_000_000_000,
                        ..Default::default()
                    },
                    stamp_now: false,
                },
                None,
            )
            .expect("delivery row");
        assert!(inserted);
        let feed = host.notification_feed(None, BotNotificationFeedOptions::default()).expect("notification feed");
        assert_eq!(feed.notifications.len(), 1);
        assert_eq!(feed.notifications[0].id, "run-notify");
        assert_eq!(feed.notifications[0].routine_name, "Morning brief");
        assert_eq!(feed.notifications[0].status.as_deref(), Some("succeeded"));
        assert_eq!(feed.notifications[0].preview, "All good");

        // The scheduler core runs a due routine through the real executor.
        drop(fixture.schedule_store.set_enabled(&routine.id, true));
        let runnable = fixture.schedule_store.get(&routine.id).expect("task");
        let due = runnable.next_run_at.expect("next fire");
        let run = host.schedule_core().fire_due(&runnable, due).expect("fire due");
        assert_eq!(run.result, "success");
        assert_eq!(sessions.sent().len(), 1);
        host.shutdown();
    }

    // --- Loopback MCP mock server (zero real network) ---

    struct MockMcp {
        url: String,
        stop: Arc<AtomicBool>,
    }

    impl Drop for MockMcp {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    fn write_http(stream: &mut std::net::TcpStream, status: &str, content_type: &str, body: &str) {
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).expect("mock response head");
        stream.write_all(body.as_bytes()).expect("mock response body");
        stream.flush().expect("mock response flush");
    }

    fn read_http_body(stream: &mut std::net::TcpStream) -> Option<String> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut header_end = None;
        let mut content_length = 0usize;
        while header_end.is_none() {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                header_end = Some(position);
                let headers = String::from_utf8_lossy(&buffer[..position]).to_ascii_lowercase();
                for line in headers.lines() {
                    if let Some(value) = line.strip_prefix("content-length:") {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
        }
        let start = header_end? + 4;
        while buffer.len() < start + content_length {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        let end = (start + content_length).min(buffer.len());
        Some(String::from_utf8_lossy(&buffer[start..end]).into_owned())
    }

    fn spawn_mock_mcp(tools: serde_json::Value, on_call: MockOnCall) -> MockMcp {
        let listener = TcpListener::bind("127.0.0.1:0").expect("mock MCP listener");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // macOS hands the listener's non-blocking mode to each accepted socket, and a
                        // request that is still on its way would then read as an empty one.
                        stream.set_nonblocking(false).expect("blocking");
                        stream.set_read_timeout(Some(Duration::from_secs(10))).expect("mock read timeout");
                        let Some(body) = read_http_body(&mut stream) else { continue };
                        let request: serde_json::Value = match serde_json::from_str(&body) {
                            Ok(value) => value,
                            Err(_) => continue,
                        };
                        let method = request.get("method").and_then(serde_json::Value::as_str).unwrap_or("");
                        let id = request.get("id").cloned();
                        if method == "notifications/initialized" || id.is_none() {
                            write_http(&mut stream, "202 Accepted", "application/json", "");
                            continue;
                        }
                        let result = match method {
                            "initialize" => serde_json::json!({
                                "protocolVersion": "2025-06-18",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "loopback-mock", "version": "1.0.0" }
                            }),
                            "tools/list" => serde_json::json!({ "tools": tools }),
                            "tools/call" => {
                                let params = request.get("params").cloned().unwrap_or(serde_json::Value::Null);
                                let name = params.get("name").and_then(serde_json::Value::as_str).unwrap_or("");
                                let args = params.get("arguments").cloned().unwrap_or_else(|| serde_json::json!({}));
                                let payload = on_call(name, &args);
                                let text = serde_json::to_string(&payload).unwrap_or_default();
                                serde_json::json!({
                                    "content": [{ "type": "text", "text": text }],
                                    "structuredContent": payload
                                })
                            }
                            _ => serde_json::json!({}),
                        };
                        let response = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id.unwrap_or(serde_json::Value::Number(0.into())),
                            "result": result
                        });
                        write_http(&mut stream, "200 OK", "application/json", &response.to_string());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::park_timeout(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        MockMcp { url: format!("http://127.0.0.1:{port}/mcp"), stop }
    }

    // --- Synthetic Composio calendar responses (same shape as the parity fixtures) ---

    fn object_schema(properties: serde_json::Value, required: Vec<&str>) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        })
    }

    fn synthetic_calendar_executor_output_schema() -> serde_json::Value {
        let string = serde_json::json!({ "type": "string" });
        let result = object_schema(
            serde_json::json!({
                "tool_slug": string,
                "index": { "type": "integer" },
                "response": { "type": ["object", "null"] },
                "error": { "type": ["string", "null"] }
            }),
            vec!["tool_slug", "index"],
        );
        let data = object_schema(
            serde_json::json!({
                "results": { "type": "array", "items": result },
                "total_count": { "type": "integer" },
                "success_count": { "type": "integer" },
                "error_count": { "type": "integer" },
                "session": { "type": ["object", "null"] },
                "next_steps": { "type": ["array", "null"] },
                "remote_file_info": { "type": ["object", "null"] }
            }),
            vec!["results", "total_count", "success_count", "error_count"],
        );
        object_schema(
            serde_json::json!({
                "successful": { "type": "boolean" },
                "error": { "type": ["string", "null"] },
                "data": data
            }),
            vec!["successful", "data"],
        )
    }

    fn synthetic_calendar_tools() -> serde_json::Value {
        let string = serde_json::json!({ "type": "string" });
        let search = object_schema(
            serde_json::json!({
                "queries": {
                    "type": "array",
                    "items": object_schema(serde_json::json!({ "use_case": string }), vec!["use_case"]),
                    "minItems": 1,
                    "maxItems": 1
                },
                "session": object_schema(serde_json::json!({ "generate_id": { "type": "boolean" } }), vec!["generate_id"])
            }),
            vec!["queries", "session"],
        );
        let schemas = object_schema(
            serde_json::json!({
                "tool_slugs": { "type": "array", "items": string },
                "include": { "type": "array", "items": { "type": "string", "enum": ["input_schema", "output_schema"] } },
                "session_id": string
            }),
            vec!["tool_slugs"],
        );
        let executor = object_schema(
            serde_json::json!({
                "tools": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 1,
                    "items": object_schema(
                        serde_json::json!({
                            "tool_slug": { "type": "string", "enum": ["GOOGLECALENDAR_LIST_CALENDARS", "GOOGLECALENDAR_EVENTS_LIST", "GOOGLECALENDAR_EVENTS_GET"] },
                            "arguments": { "type": "object" },
                            "account": { "type": "string", "minLength": 3, "maxLength": 256 }
                        }),
                        vec!["tool_slug", "arguments", "account"],
                    )
                },
                "sync_response_to_workbench": { "type": "boolean", "const": false },
                "session_id": string
            }),
            vec!["tools", "sync_response_to_workbench"],
        );
        serde_json::json!([
            {
                "name": "COMPOSIO_SEARCH_TOOLS",
                "description": "Search Composio tools",
                "inputSchema": search,
                "annotations": { "readOnlyHint": true }
            },
            {
                "name": "COMPOSIO_GET_TOOL_SCHEMAS",
                "description": "Get tool schemas",
                "inputSchema": schemas,
                "annotations": { "readOnlyHint": true }
            },
            {
                "name": "COMPOSIO_MULTI_EXECUTE_TOOL",
                "description": "Execute Composio tools",
                "inputSchema": executor,
                "outputSchema": synthetic_calendar_executor_output_schema(),
                "annotations": { "readOnlyHint": false }
            }
        ])
    }

    fn synthetic_calendar_schemas() -> serde_json::Value {
        let string = serde_json::json!({ "type": "string" });
        let input = [
            object_schema(
                serde_json::json!({
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "page_token": string
                }),
                vec!["max_results"],
            ),
            object_schema(
                serde_json::json!({
                    "calendarId": string,
                    "timeMin": string,
                    "timeMax": string,
                    "timeZone": string,
                    "pageToken": string,
                    "fields": string,
                    "singleEvents": { "type": "boolean" },
                    "showDeleted": { "type": "boolean" },
                    "maxResults": { "type": "integer", "maximum": 50 }
                }),
                vec!["calendarId", "timeMin", "timeMax"],
            ),
            object_schema(
                serde_json::json!({
                    "calendar_id": string,
                    "event_id": string,
                    "time_zone": string
                }),
                vec!["calendar_id", "event_id"],
            ),
        ];
        let mut definitions = serde_json::Map::new();
        for (index, slug) in
            ["GOOGLECALENDAR_LIST_CALENDARS", "GOOGLECALENDAR_EVENTS_LIST", "GOOGLECALENDAR_EVENTS_GET"]
                .iter()
                .enumerate()
        {
            let mut output = object_schema(
                serde_json::json!({
                    "data": { "type": "object" },
                    "successful": { "type": "boolean" },
                    "error": string,
                    "items": { "type": "array", "items": { "type": "object" } },
                    "nextPageToken": string,
                    "next_page_token": string,
                    "id": string,
                    "status": string
                }),
                vec![],
            );
            output.as_object_mut().unwrap().insert("additionalProperties".to_owned(), serde_json::Value::Bool(true));
            definitions.insert(
                (*slug).to_owned(),
                serde_json::json!({
                    "tool_slug": *slug,
                    "toolkit": "GOOGLECALENDAR",
                    "hasFullSchema": true,
                    "input_schema": input[index],
                    "output_schema": output
                }),
            );
        }
        serde_json::json!({
            "successful": true,
            "data": {
                "success": true,
                "not_found": [],
                "tool_schemas": definitions
            }
        })
    }

    fn synthetic_calendar_search(account_ids: &[&str]) -> serde_json::Value {
        let accounts: Vec<serde_json::Value> = account_ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id": *id,
                    "alias": "synthetic-alias",
                    "status": "ACTIVE",
                    "is_default": true,
                    "user_info": { "email": "owner@example.test" }
                })
            })
            .collect();
        serde_json::json!({
            "successful": true,
            "data": {
                "session": { "id": "synthetic-private-session" },
                "toolkit_connection_statuses": [{
                    "toolkit": "googlecalendar",
                    "has_active_connection": !accounts.is_empty(),
                    "accounts": accounts
                }]
            }
        })
    }

    fn synthetic_calendar_executor(slug: &str, response: serde_json::Value, error: Option<&str>) -> serde_json::Value {
        let mut result = serde_json::Map::new();
        result.insert("tool_slug".to_owned(), serde_json::Value::String(slug.to_owned()));
        result.insert("index".to_owned(), serde_json::Value::Number(0.into()));
        if let Some(error) = error {
            result.insert("error".to_owned(), serde_json::Value::String(error.to_owned()));
        } else {
            result.insert("response".to_owned(), response);
        }
        serde_json::json!({
            "successful": true,
            "data": {
                "total_count": 1,
                "success_count": if error.is_some() { 0 } else { 1 },
                "error_count": if error.is_some() { 1 } else { 0 },
                "results": [serde_json::Value::Object(result)]
            }
        })
    }

    fn inspection_metadata_tools() -> serde_json::Value {
        serde_json::json!([
            {
                "name": "COMPOSIO_SEARCH_TOOLS",
                "inputSchema": {
                    "type": "object",
                    "required": ["queries", "session"],
                    "properties": {
                        "queries": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["use_case"],
                                "properties": { "use_case": { "type": "string" } }
                            }
                        },
                        "session": {
                            "type": "object",
                            "required": ["generate_id"],
                            "properties": { "generate_id": { "type": "boolean" } }
                        }
                    }
                }
            },
            {
                "name": "COMPOSIO_GET_TOOL_SCHEMAS",
                "inputSchema": {
                    "type": "object",
                    "required": ["tool_slugs"],
                    "properties": { "tool_slugs": { "type": "array", "items": { "type": "string" } } }
                }
            },
            {
                "name": "COMPOSIO_MULTI_EXECUTE_TOOL",
                "inputSchema": { "type": "object", "properties": { "account": { "type": "string" } } }
            }
        ])
    }

    fn inspection_search_reply() -> serde_json::Value {
        let slugs = ["GMAIL_FETCH_EMAILS", "GOOGLECALENDAR_EVENTS_LIST"];
        let results: Vec<serde_json::Value> = slugs
            .iter()
            .enumerate()
            .map(|(index, slug)| {
                serde_json::json!({
                    "index": index + 1,
                    "use_case": "Schema inspection",
                    "primary_tool_slugs": [slug],
                    "related_tool_slugs": [],
                    "toolkits": [if index > 0 { "googlecalendar" } else { "gmail" }],
                    "reasoning": "Synthetic metadata",
                    "task_difficulty": "simple"
                })
            })
            .collect();
        let mut tool_schemas = serde_json::Map::new();
        for slug in slugs {
            tool_schemas.insert(
                slug.to_owned(),
                serde_json::json!({ "schemaRef": { "tool": "COMPOSIO_GET_TOOL_SCHEMAS", "args": { "tool_slugs": [slug] } } }),
            );
        }
        let statuses: Vec<serde_json::Value> = ["gmail", "googlecalendar"]
            .iter()
            .map(|toolkit| {
                serde_json::json!({
                    "toolkit": toolkit,
                    "has_active_connection": true,
                    "connection_details": { "connected_account_id": "ca_syntheticactive00001" },
                    "description": "Synthetic toolkit.",
                    "status_message": "Connected"
                })
            })
            .collect();
        serde_json::json!({
            "successful": true,
            "data": {
                "results": results,
                "tool_schemas": serde_json::Value::Object(tool_schemas),
                "toolkit_connection_statuses": statuses,
                "time_info": {
                    "current_time_utc": "2026-11-03T12:00:00Z",
                    "current_time_utc_epoch_seconds": 1_793_707_200,
                    "message": "Synthetic time."
                },
                "next_steps_guidance": ["Synthetic guidance."],
                "session": {
                    "id": "synthetic-session",
                    "generate_id": true,
                    "instructions": "Synthetic instructions."
                }
            }
        })
    }

    fn inspection_schema_reply(args: &serde_json::Value) -> serde_json::Value {
        let slugs = args.get("tool_slugs").and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
        let mut tool_schemas = serde_json::Map::new();
        for slug in slugs {
            let slug = slug.as_str().unwrap_or_default();
            tool_schemas.insert(
                slug.to_owned(),
                serde_json::json!({
                    "tool_slug": slug,
                    "toolkit": if slug.starts_with("GMAIL") { "gmail" } else { "googlecalendar" },
                    "hasFullSchema": true,
                    "description": "Synthetic schema",
                    "input_schema": { "type": "object", "properties": { "account": { "type": "string" } } }
                }),
            );
        }
        serde_json::json!({
            "successful": true,
            "data": { "success": true, "not_found": [], "tool_schemas": serde_json::Value::Object(tool_schemas) }
        })
    }

    fn composio_probe_server() -> McpServer {
        let preset = aiden_mcp::presets::get_mcp_preset("composio").expect("composio preset");
        aiden_mcp::presets::server_from_preset(&preset, None, &McpPresetHost::current()).expect("composio server")
    }

    fn test_memory_secrets(server: &McpServer) -> Arc<dyn McpSecretStore> {
        let memory = Arc::new(aiden_chat_orchestration::mcp::controls::MemoryMcpSecretStore::new());
        let binding = aiden_mcp::credentials::mcp_preset_key_binding(server);
        memory.set_provider_key(&preset_secret_id(&server.id), "test-composio-key", &binding);
        memory
    }

    async fn assert_composio_probe(calendar_read: bool) {
        let tools = if calendar_read { synthetic_calendar_tools() } else { inspection_metadata_tools() };
        let on_call: MockOnCall = if calendar_read {
            Arc::new(|name, args| match name {
                "COMPOSIO_SEARCH_TOOLS" => synthetic_calendar_search(&["ca_syntheticactive00001"]),
                "COMPOSIO_GET_TOOL_SCHEMAS" => synthetic_calendar_schemas(),
                "COMPOSIO_MULTI_EXECUTE_TOOL" => {
                    let tool = args
                        .get("tools")
                        .and_then(serde_json::Value::as_array)
                        .and_then(|tools| tools.first())
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({}));
                    let slug = tool
                        .get("tool_slug")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("GOOGLECALENDAR_EVENTS_LIST")
                        .to_owned();
                    let account = tool.get("account").and_then(serde_json::Value::as_str).unwrap_or_default();
                    if account != "ca_syntheticactive00001" {
                        synthetic_calendar_executor(&slug, serde_json::Value::Null, Some("Connected account not found"))
                    } else {
                        let observed = serde_json::json!({
                            "id": "actual-observed-event",
                            "status": "confirmed",
                            "summary": "Private timed event",
                            "recurringEventId": "actual-series",
                            "originalStartTime": { "dateTime": "2026-11-04T18:00:00Z" },
                            "start": { "dateTime": "2026-11-04T18:00:00Z" },
                            "end": { "dateTime": "2026-11-04T18:15:00Z" }
                        });
                        match slug.as_str() {
                            "GOOGLECALENDAR_LIST_CALENDARS" => synthetic_calendar_executor(
                                &slug,
                                serde_json::json!({
                                    "items": [{
                                        "id": "calendar@example.test",
                                        "summary": "Synthetic calendar title",
                                        "accessRole": "reader"
                                    }]
                                }),
                                None,
                            ),
                            "GOOGLECALENDAR_EVENTS_LIST" => {
                                synthetic_calendar_executor(&slug, serde_json::json!({ "items": [observed] }), None)
                            }
                            "GOOGLECALENDAR_EVENTS_GET" => synthetic_calendar_executor(&slug, observed, None),
                            _ => synthetic_calendar_executor(&slug, serde_json::Value::Null, Some("Unsupported tool")),
                        }
                    }
                }
                _ => serde_json::json!({ "successful": false, "error": "unexpected tool" }),
            })
        } else {
            Arc::new(|name, args| match name {
                "COMPOSIO_SEARCH_TOOLS" => inspection_search_reply(),
                "COMPOSIO_GET_TOOL_SCHEMAS" => inspection_schema_reply(args),
                _ => serde_json::json!({ "successful": false, "error": "unexpected tool" }),
            })
        };
        let mock = spawn_mock_mcp(tools, on_call);
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile_dir = std::fs::canonicalize(tmp.path()).expect("canonical").to_string_lossy().into_owned();
        let server = composio_probe_server();
        let configured_server = server.clone();
        let url = mock.url.clone();
        let deps = ComposioProbeDeps {
            profile_dir,
            configured: Arc::new(move || Some(configured_server.clone())),
            secrets: Some(test_memory_secrets(&server)),
            approvals: None,
            environment: EnvSnapshot::empty(),
            now: Arc::new(|| 1_793_793_600_000),
            connect_override: Some(Arc::new(move |client, resolved, _signal, is_current| {
                let url = url.clone();
                Box::pin(async move {
                    let mut options = McpFetchPolicyOptions::new(url.clone(), SystemFetch::new());
                    for (name, value) in &resolved.headers {
                        options.service_headers.set(name.clone(), value.clone());
                    }
                    options.is_current = Some(is_current);
                    let policy = McpFetchPolicy::new(options).map_err(|error| error.message().to_owned())?;
                    client
                        .connect(McpHttpTransport::new(&url, policy))
                        .await
                        .map_err(|error| error.message().to_owned())
                })
            })),
        };
        let message = run_composio_probe_async(deps, calendar_read).await.expect("probe");
        if calendar_read {
            assert_eq!(message, "Calendar's exact-account read check passed.");
        } else {
            assert!(
                message.contains("does not verify account routing"),
                "unexpected metadata probe message: {message}"
            );
        }
        let file = tmp.path().join(if calendar_read {
            "composio-calendar-read-check.json"
        } else {
            "composio-watch-inspection.json"
        });
        assert!(file.is_file(), "the probe saved its private diagnostic file");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_composio_metadata_and_calendar_probes_run_against_loopback_mcp() {
        assert_composio_probe(false).await;
        assert_composio_probe(true).await;
    }

    // --- Synthetic iMCP Mail metadata and capability catalog ---

    fn synthetic_mail_tools() -> serde_json::Value {
        let list = serde_json::json!({"type":"object","additionalProperties":false,"properties":{}});
        let search = serde_json::json!({
            "type":"object",
            "additionalProperties":false,
            "properties":{
                "sender":{"type":"string"},
                "subject":{"type":"string"},
                "mailbox":{"type":"string"},
                "start":{"type":"string"},
                "end":{"type":"string"},
                "isRead":{"type":"boolean"},
                "limit":{"type":"integer","minimum":1,"maximum":100},
                "cursor":{"type":"string"}
            }
        });
        serde_json::json!([
            {
                "name": "mail_mailboxes_list",
                "description": "List mailboxes",
                "inputSchema": list,
                "annotations": { "readOnlyHint": true, "openWorldHint": false }
            },
            {
                "name": "mail_messages_search",
                "description": "Search mail",
                "inputSchema": search,
                "annotations": { "readOnlyHint": true, "openWorldHint": false }
            }
        ])
    }

    fn synthetic_mail_remote_tools() -> Vec<BotMcpRemoteTool> {
        let raw = synthetic_mail_tools();
        raw.as_array()
            .unwrap()
            .iter()
            .map(|tool| BotMcpRemoteTool {
                name: tool["name"].as_str().unwrap().to_owned(),
                description: tool["description"].as_str().map(str::to_owned),
                input_schema: Some(tool["inputSchema"].clone().into()),
                output_schema: None,
                annotations: Some(tool["annotations"].clone().into()),
                execution: None,
            })
            .collect()
    }

    fn full_capability_store(
        dir: &Path,
        bot_id: &str,
        server_id: &str,
        fingerprint: &str,
        metadata: &[BotMcpRemoteTool],
    ) -> Arc<BotCapabilityStore> {
        full_capability_store_for(dir, bot_id, &[server_id], fingerprint, metadata)
    }

    fn full_capability_store_for(
        dir: &Path,
        bot_id: &str,
        server_ids: &[&str],
        fingerprint: &str,
        metadata: &[BotMcpRemoteTool],
    ) -> Arc<BotCapabilityStore> {
        let connection = |server_id: &&str| {
            let grant = imcp_source_connection(server_id, fingerprint, metadata).expect("mail grant");
            let tools: Vec<serde_json::Value> = grant
                .tools
                .iter()
                .map(|tool| {
                    serde_json::json!({
                        "name": tool.name,
                        "inputSchemaFingerprint": tool.input_schema_fingerprint,
                        "outputSchemaFingerprint": tool.output_schema_fingerprint,
                        "effect": tool.effect,
                        "effectFingerprint": tool.effect_fingerprint
                    })
                })
                .collect();
            serde_json::json!({
                "sourceId": server_id,
                "label": "Mail",
                "available": true,
                "connectionFingerprint": fingerprint,
                "tools": tools
            })
        };
        let connections: Vec<serde_json::Value> = server_ids.iter().map(connection).collect();
        let inventory = serde_json::json!({
            "providers": [{
                "sourceId": "unavailable-default",
                "label": "Default",
                "available": false,
                "connectionFingerprint": "b".repeat(64),
                "models": [{
                    "sourceId": "missing",
                    "label": "Missing",
                    "available": false,
                    "modelFingerprint": "c".repeat(64)
                }]
            }],
            "fileScopes": [
                { "sourceId": "full", "label": "Full", "kind": "full_mac", "available": true, "scopeFingerprint": "d".repeat(64) },
                { "sourceId": "home", "label": "Home", "kind": "bot_home", "available": true, "scopeFingerprint": "e".repeat(64) }
            ],
            "shell": { "available": false, "shellFingerprint": "f".repeat(64) },
            "connections": connections,
            "skills": [],
            "otherCapabilities": [{
                "kind": "schedules",
                "label": "Schedules",
                "available": true,
                "capabilityFingerprint": "1".repeat(64)
            }]
        });
        let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).expect("mint");
        let snapshot = build_bot_capability_catalog_snapshot_from_value(
            &inventory,
            aiden_bots::capability::shared::BotNoticeStatus::Pending,
            &mint,
        )
        .expect("snapshot");
        std::fs::create_dir_all(dir).expect("capability dir");
        let root = dir.to_path_buf();
        let store = Arc::new(BotCapabilityStore::new(BotCapabilityStoreOptions::new(move || root.clone())));
        store.initialize().expect("initialize");
        store
            .acknowledge_notice(
                DESKTOP_AUDIENCE_ID,
                &serde_json::json!({
                    "version": BOT_FULL_ACCESS_NOTICE_VERSION,
                    "decision": "continue_full",
                    "confirmedForeground": true
                }),
                None,
                false,
            )
            .expect("notice");
        let policy = store
            .create_bot_policy(&StoreCreateBotPolicyInput {
                bot_id,
                catalog: &snapshot.catalog,
                access: &serde_json::json!({
                    "accessMode": "full",
                    "catalogRevision": snapshot.catalog.revision,
                    "confirmedForeground": true
                }),
                binding: None,
                model_binding: None,
                vision_model_binding: None,
                assert_current: None,
            })
            .expect("bot policy");
        store
            .create_chat_policy(&StoreCreateChatPolicyInput {
                chat_id: "chat-test",
                bot_id,
                expected_bot_policy_revision: &policy.revision,
                catalog: &snapshot.catalog,
                custom: None,
                assert_current: None,
            })
            .expect("chat policy");
        store
    }

    fn loopback_client_opener(url: String, fingerprint: String) -> DesktopWithConnectorClient {
        Arc::new(move |_server, signal, _foreground, action| {
            let url = url.clone();
            let fingerprint = fingerprint.clone();
            Box::pin(async move {
                let mut options = McpFetchPolicyOptions::new(url.clone(), SystemFetch::new());
                options.is_current = Some({
                    let signal = signal.clone();
                    Arc::new(move || !signal.is_aborted())
                });
                let policy = McpFetchPolicy::new(options)
                    .map_err(|error| BotConnectorWatchError::unavailable(error.message().to_owned()))?;
                let client = Arc::new(McpClient::new("aiden-desktop-routine-test", "0.5.0"));
                client
                    .connect(McpHttpTransport::new(&url, policy))
                    .await
                    .map_err(|error| BotConnectorWatchError::unavailable(error.message().to_owned()))?;
                let port: Arc<dyn BotConnectorMcpClientPort> = Arc::new(DesktopMcpClientPort {
                    client,
                    signal: signal.clone(),
                    fingerprint,
                    assert_current: Arc::new(|| Ok(())),
                    close_runtime: tokio::runtime::Handle::try_current().ok(),
                });
                action(port).await
            })
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_connector_watch_discovery_and_authorization_use_real_hosts() {
        let mock = spawn_mock_mcp(
            synthetic_mail_tools(),
            Arc::new(|name, _args| match name {
                "mail_mailboxes_list" => serde_json::json!({
                    "@context": "https://schema.org",
                    "@type": "ItemList",
                    "itemListElement": [{
                        "@id": "mailbox-one",
                        "name": "Inbox",
                        "account": { "@id": "account-one", "email": "owner@example.test" }
                    }]
                }),
                "mail_messages_search" => serde_json::json!({
                    "@context": "https://schema.org",
                    "@type": "ItemList",
                    "itemListElement": [],
                    "nextCursor": null,
                    "localIndex": { "indexedMessageCount": 0, "syncStatus": "unknown" }
                }),
                _ => serde_json::json!({}),
            }),
        );
        let fixture = fixture();
        let sessions = TestSession::new();
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let raised = Arc::new(Mutex::new(Vec::new()));
        let server_id = "preset-imcp";
        let fingerprint = "a".repeat(64);
        let metadata = synthetic_mail_remote_tools();
        let capability = full_capability_store(
            &fixture.profile_dir.join("capability-test"),
            &fixture.bot_id,
            server_id,
            &fingerprint,
            &metadata,
        );
        let mut deps = simple_deps(
            &fixture,
            Arc::clone(&sessions) as Arc<dyn DesktopRoutineSessionPort>,
            capability,
            Arc::clone(&delivered),
            raised,
        );
        let loopback_server = McpServer {
            id: server_id.to_owned(),
            name: "iMCP Mail".to_owned(),
            preset_id: Some("imcp".to_owned()),
            transport: McpTransport::Http,
            url: Some(mock.url.clone()),
            enabled: true,
            ..Default::default()
        };
        deps.configured_servers = Arc::new(move || vec![loopback_server.clone()]);
        deps.existing_connector = Arc::new(move |id: &str| id == server_id);
        deps.mail_available = true;
        deps.with_client = loopback_client_opener(mock.url.clone(), fingerprint.clone());
        let host = DesktopBotEventRoutinesHost::new(deps).expect("host");
        let sources: BotConnectorWatchSourceList =
            host.discover_connector_sources(&fixture.bot_id).await.expect("discover");
        assert_eq!(sources.choices.len(), 1, "{:?}", sources.unavailable_reasons);
        assert_eq!(sources.choices[0].provider_label, "iMCP Mail");
        assert_eq!(sources.choices[0].resource_label, "Inbox");
        let mutation_id = "11111111-1111-4111-8111-111111111111".to_owned();
        let create_input = aiden_json::parse(
            &serde_json::json!({
                "botId": fixture.bot_id,
                "sourceChoiceId": sources.choices[0].id,
                "mutationId": mutation_id,
                "name": "Inbox watch",
                "prompt": "Tell me about new mail.",
                "condition": { "kind": "email", "unreadOnly": false },
                "everyMinutes": 15
            })
            .to_string(),
        )
        .expect("json");
        let view = host.connector_watches().create(create_input).await.expect("create watch");
        assert_eq!(view.name, "Inbox watch");
        assert!(view.enabled);
        assert_eq!(view.state, "waiting");
        assert_eq!(view.every_minutes, 15);
        let listed = host.connector_watches().list(&fixture.bot_id).await.expect("list");
        assert_eq!(listed.watches.len(), 1);
        host.shutdown();
    }

    #[test]
    fn desktop_composio_probe_accepts_only_the_old_stub_messages_as_unwired() {
        assert!(is_unwired_composio_probe_answer(COMPOSIO_PROBE_STUB_MESSAGES[0]));
        assert!(is_unwired_composio_probe_answer(COMPOSIO_PROBE_STUB_MESSAGES[1]));
        assert!(!is_unwired_composio_probe_answer(
            "Composio’s watch schemas were inspected. This metadata check does not verify account routing."
        ));
    }
}
