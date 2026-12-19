//! Headless `aiden serve` flag parsing, ordered startup, Unix control socket server,
//! drain-then-settle shutdown, terminal pairing QR display, Tailscale pairing preparation,
//! and Linux Bonjour/Avahi discovery publisher (ports `packages/cli/src/{serve,serve-command,
//! pairing-display,tailscale-setup-message}.ts` and the startup/discovery helpers of `remote.ts`
//! and `reachability.ts`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, SpecTool, ToolFailure, ToolUpdates};
use aiden_agent_runtime::codemode::{
    CodemodeExecuteFuture, CodemodeToolOutcome, PiCodemodeHost, create_pi_codemode_tool,
};
use aiden_analytics::report::report_analytics_event;
use aiden_approvals::approval_mode::ApprovalMode;
use aiden_bot_runtime::bot_app_adapters::{
    BotStoreAdapter, ChatStoreAdapter, FileMigrationSealAdapter, LifecycleJournalAdapter, ManagedWorkspaceAdapter,
};
use aiden_bot_runtime::bot_extension::bot_script_may_call;
use aiden_bots::application_service::{
    AppBotAccessUpdate, AppBotBinding, AppCatalogPort, AppCatalogSnapshot, AppChatAccessUpdate, AppRetainedProvider,
    BotApplicationDeps, BotApplicationError, BotApplicationService, BotCapabilityStoreAppPort,
    CreateBotApplicationInput, CreateBotChatInput, UpdateBotAccessInput,
};
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::catalog_main::{
    BindCustomInput, BotCapabilityCatalogMainService, BotCatalogMainHooks, BotRetainedProvider, CatalogSnapshotInput,
    ReconcileCatalogInput,
};
use aiden_bots::capability::contracts::{
    BootstrapMarkerPhase, BotCapabilityBootstrapMarker, BotCapabilityBootstrapMarkerState, BotCapabilityRollbackAnchor,
};
use aiden_bots::capability::errors::BotCapabilityUnavailableError;
use aiden_bots::capability::incarnation_store::{
    BotCapabilityIncarnationStore as _, StoreIncarnationAdapter, create_bot_capability_incarnation_store,
};
use aiden_bots::capability::inventory_ports::{BotCapabilityInventoryPortDeps, create_bot_capability_inventory_ports};
use aiden_bots::capability::inventory_support::{
    AppSettings as BotAppSettings, BotApprovedLocationInput, ProviderConfig,
};
use aiden_bots::capability::shared::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotCustomSelection, CapabilityError, bot_capability_facts_fingerprint,
};
use aiden_bots::capability::state_checkpoint::{
    BotCapabilityInitialBootstrapDisposition, BotCapabilityStateCheckpointOptions,
    create_bot_capability_state_checkpoint,
};
use aiden_bots::capability::store::{BotCapabilityStore, BotCapabilityStoreOptions};
use aiden_bots::capability::store_core::{
    BotCapabilityIncarnationInput, BotCapabilityIncarnationNamespace, BotNoticeRevokePolicy, revoke_bot_notice_audience,
};
use aiden_bots::capability_key_store::BotCapabilityOpaqueKeyStore;
use aiden_bots::file_tool_router::{
    BotFileToolAccess, BotFileToolLocation, BotFileToolProtectedRoot, BotFileToolRouterOptions,
    PinnedWorkspaceRootIdentity, build_bot_file_tools,
};
use aiden_bots::lifecycle_journal::{FileBotLifecycleJournalOptions, create_bot_lifecycle_journal};
use aiden_bots::managed_workspace::{
    BotManagedWorkspaceIncarnation, FileBotManagedWorkspaceStorageOptions, create_bot_managed_workspace_service,
};
use aiden_bots::mcp_inventory::{
    BotMcpIncarnationRow, BotMcpInventoryDeps, BotMcpRemoteTool, BotMcpScopeCache, BotMcpScopeCacheOptions,
    resolve_bot_mcp_inventory,
};
use aiden_bots::mutation_gate::BotMutationGate;
use aiden_bots::pause_store::{BotPauseOrigin, BotPauseStore, BotPauseStoreOptions};
use aiden_bots::runtime_authority::{
    BotRuntimeChatPolicyStamp, BotRuntimeEffectiveAuthority, BotRuntimeFileAuthority, BotRuntimeFileAuthorityMode,
    BotRuntimeManagedHomeAuthority, BotRuntimeMcpToolAuthority, BotRuntimePolicyStamp, BotRuntimeProviderAuthority,
    BotRuntimeShellAuthority,
};
use aiden_bots::runtime_inventory_lease::BotRuntimeInventoryLeaseRegistry;
use aiden_bots::skill_inventory::{BotSkillInventoryDeps, DiscoveredSkillInput, resolve_bot_capability_skills};
use aiden_bots::tool_authority::{
    BotAgentTool, BotToolAdmissionPort, bot_mcp_live_tool_grant_facts, bot_mcp_live_tool_matches_grant,
    protect_admitted_bot_tool,
};
use aiden_bots::types::{BotCreateInput, BotDefinition, BotUpdateInput};
use aiden_bots::{BotStore, BotStoreOptions};
use aiden_chat_orchestration::mcp::McpManager;
use aiden_chats::read_markers::ChatReadMarkerStore;
use aiden_chats::store::{ChatStore, Subscription as ChatSubscription};
use aiden_chats::triage::{
    AttentionListener, AttentionRun, AttentionRunSource, ChatTriageStore, wake_triage_on_attention,
};
use aiden_core::{Clock as _, EnvSnapshot, RandomIds, SystemClock};
use aiden_hooks::{HookListing, HookScope, HookService, HookServiceDeps, HookStatus, HookTestTarget};
use aiden_mcp_server::tools::AnalyticsReport;
use aiden_mcp_server::{
    AidenMcpAccessLevel, AidenMcpHost, AidenMcpHostOptions, AidenMcpProvenanceLog, AidenMcpServices,
    AidenMcpToolDependencies, AidenMcpToolRunner, RegistryMcpStateStore, RemoteMcpServices,
};
use aiden_pi_ai::{
    AbortHandle, AssistantMessage, Content, Context, ImageContent, Message, MessageContent, SimpleStreamOptions,
    StopReason, ThinkingContent, Tool, ToolCall, ToolResultMessage, UserMessage,
};
use aiden_profile::{HostProbe as _, RealHost};
use aiden_remote_host::approved_roots::{AddFolderOptions, ApprovedRootService};
use aiden_remote_host::browser::{BrowserOptions, RemoteWorkspaceBrowserService};
use aiden_remote_host::chat_progress::{ChatProgressPorts, ChatProgressService};
use aiden_remote_host::chat_progress_agents::{AgentProgressPorts, AgentSnapshotList, PendingAgentQuestion};
use aiden_remote_host::chat_progress_authorize::{
    AcquireAuthorization, ChatProgressAuthorizePorts, ChatProgressAuthorizer, DeviceLookup, ProgressAuthorizeDevice,
    ReleaseAuthorization,
};
use aiden_remote_host::files::WorkspaceOwnerRegistry;
use aiden_remote_host::handles::{HandleStore, SystemFilesystem};
use aiden_remote_host::host_feed::{FeedLiveRun, HostFeedOptions, HostFeedService, HostFeedState};
use aiden_remote_host::host_runs::{
    AskOutcome, HostRunControls, HostRunOptions, HostRunOrigin, HostRunPromptResolution,
    HostRunRegistry as RemoteRunRegistry, HostRunService, HostRunServiceOptions, InputAdmission,
};
use aiden_remote_host::lan_hostname::{LanPlatform, lan_hostnames};
use aiden_remote_host::memory_settings::MemorySettingsPort;
use aiden_remote_host::operations::{IdempotencyLedger, LedgerOptions};
use aiden_remote_host::pairing::{PairingState, PairingStatus, PairingTransport};
use aiden_remote_host::ports::{HostRunsPort, ModelsPort, SchedulesPort, WorkspacesPort};
use aiden_remote_host::progress_events::ChatProgressEvents;
use aiden_remote_host::revocation::{DeviceResource, RevocationResources, revoke_runtime_device};
use aiden_remote_host::state::{
    ConnectionMode, DeviceType, IssueDeviceInput, StateDependencies, StateDocument, StateRegistry, StateStorage,
    SystemStateDependencies, create_default_state,
};
use aiden_remote_host::streams::{JournalWrite, Pull, StreamOptions, StreamService};
use aiden_remote_host::util::{BoxFut, b64url};
use aiden_remote_host::workspaces::{
    RemoteWorkspaceService, WorkspaceApplicationPort, WorkspaceLifecycle, WorkspaceServiceOptions,
};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::Capability;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_server::access::{
    AccessStatus, BonjourFailure, BonjourInput, BonjourPublisher, RemoteAccessOptions, RemoteAccessService, RemoteApi,
    ServedIdentity, SystemBonjour, TailscalePort, memoize_workspace_api,
};
use aiden_remote_server::bots::service::{
    AidenRemoteBotService, BotAccessChange, BotApplicationPort, BotChatCreate, BotMessagingSwitch, BotServiceError,
    BotServiceOptions,
};
use aiden_remote_server::bots::{BotRecency, BotSessionAudience, RemoteBotSessionHost, RemoteBotsExtensions};
use aiden_remote_server::chats::{
    BotTurnAuthorityRequest, ChatAccess, ChatAnalytics, ChatBots, ChatService, ChatServiceDeps, ForkDeps,
    RetainedBotChatRequest, SentMessageFacts, StoreForks, SummarySources, TurnRefusal, TurnRunner, TurnStart,
    WorkspaceAdmission, WorkspaceFolderRefusalHost, workspace_folder_missing, workspace_folder_remote_refusal,
};
use aiden_remote_server::devices::HostBots;
use aiden_remote_server::features::ServerFeatureSupport;
use aiden_remote_server::router::{RouterExtensions, UsageSource};
use aiden_remote_server::schedules::ScheduleServicePort;
use aiden_remote_server::server::BindMode;
use aiden_remote_server::sse::{SseCursor, SseTiming};
use aiden_remote_server::tailscale::{
    ControllerOptions, PendingRouteOutcome, SystemTailscaleRunner, TailscaleController, TailscaleOutcomeStore,
    TailscaleOwnership,
};
use aiden_remote_tls::{TlsIdentityOptions, load_or_create_tls_identity};
use aiden_schedule::application::{
    AppMcpServer, AppWorkspaceInfo, LifecycleSaveOptions, ScheduledTaskAppDeps, ScheduledTaskApplicationService,
};
use aiden_schedule::cron::next_scheduled_runs;
use aiden_schedule::remote_schedules::{
    AidenRemoteScheduleService, PreparedScriptSelection, RemoteMcpServerItem, RemoteScheduleAppPort,
    ResolvedRemoteModel, RevisionedSettings,
};
use aiden_schedule::script::{
    BoundScriptRunOptions, ScriptLookupInput, assert_scheduled_script_binding, bind_scheduled_script,
    list_scheduled_scripts, run_bound_scheduled_script,
};
use aiden_schedule::service::{
    ScheduleExecutionPort, ScheduleServiceCore, ScheduleServiceEvents, ScheduledRunTrigger, ServiceMutationOptions,
};
use aiden_schedule::settings::{ScheduledSettingsPatch, scheduled_settings_patch};
use aiden_schedule::store::{ScheduleStore, scheduled_task_script_name};
use aiden_schedule::types::{
    ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
    ScheduledTaskSettings,
};
use aiden_schedule::tz::{system_timezone, validate_timezone};
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use aiden_subagents::background_runtime::BackgroundManagementAction;
use aiden_subagents::capability_profile::SUBAGENT_READ_TOOL_NAMES;
use aiden_subagents::child_runtime::AssembledChildTool;
use aiden_subagents::contracts::{SubagentTaskResult, SubagentTaskStatus};
use aiden_subagents::escalation_v2::SubagentEscalationBlockingKind;
use aiden_subagents::supervisor::BOT_SUBAGENT_LIMIT_REACHED_RESULT;
use aiden_subagents::wire::{SubagentContextModeV2, SubagentRole, SubagentRunSnapshotV2};
use aiden_telegram::bot_api::{HttpTelegramTransport, TelegramBotApi, TokenResolver};
use aiden_telegram::config::TelegramConfigSnapshot;
use aiden_telegram::controls::TelegramWorkspaceChoice;
use aiden_telegram::ownership::{OwnershipAcquireResult, TelegramOwnershipLease, TelegramOwnershipOptions};
use aiden_telegram::queue::TelegramAttachment;
use aiden_telegram::service_core::{TelegramServiceConfig, TelegramServiceCore, TelegramServiceHost};
use aiden_telegram::telegram_turn::{
    ChatTurnLease, CreateTelegramChatInput, ResolvedTelegramProvider, TelegramBackgroundOwner, TelegramChatRecord,
    TelegramChatStore, TelegramLlmClient, TelegramLlmStartOptions, TelegramLlmStartParams, TelegramOwnerEvent,
    TelegramStoredProviderRef, TelegramTurnDeps, TelegramWorkspaceResolution,
};
use aiden_telegram::types::{TelegramAppSettings, TelegramSettingsPatch};
use aiden_tools::coding::{CodingToolsOptions, build_pinned_coding_tools};
use aiden_tools::seam::{ToolCall as SpecToolCall, ToolContent as SpecToolContent, ToolSpec};
use aiden_tools::web::serve_web_search_tool;
use base64::Engine as _;
use qrcode::{Color, EcLevel, QrCode};
use regex::Regex;
use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command as TokioCommand;
use tokio::sync::OnceCell;
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;

use crate::daemon_turns::{
    BackgroundSubagentsPort, CliModelRuntime, CliModelStreamFn, DaemonApprovalDecision, DaemonBotRuntime, DaemonChats,
    DaemonTurnLease, DaemonTurnOwnerClient, DaemonTurnStartParams, ResolvedCliRuntime, ScheduledInferenceOptions,
    ScheduledInferenceTask, delete_cli_bot_subagent_history, record_usages, run_scheduled_inference_with_options,
    shared_cli_mcp_manager, usage_summary_for_range,
};
use crate::serve_analytics::{
    ServerAnalyticsContext, ServerAnalyticsRun, ServerStderr, resolve_server_launch, show_server_notice_in_terminal,
    start_server_analytics,
};
use crate::serve_hosts::{
    CLI_APPS_TOKEN_STDERR_WARNING, CliAppsCommandOutput, CliBackgroundSubagents, CliBackgroundSubagentsOptions,
    CliBotRoutineExecutorFn, CliChatNoticePoster, CliChatProgressPort, CliRemoteQuestionChat, CliSubagentBudgets,
    CliSubagentRunInput, UNATTENDED_FULL_ACCESS_REQUIRED, answer_cli_remote_agent_question,
    load_cli_mcp_servers_for_pool, run_cli_subagent, workspace_folder_missing_message,
};
use crate::serve_lifetime::{
    ALLOWED_DAEMON_COMMANDS, CONTROL_COMMAND_TIMEOUT, CONTROL_IDLE_TIMEOUT, CONTROL_MAX_CLIENTS,
    CONTROL_MAX_REQUEST_BYTES, DEFAULT_STOP_TIMEOUT, DETACHED_SERVE_ENV, ExistingDirPolicy, ServeLifetime,
    StartDaemonOptions, acquire_lease, assert_daemon_socket_path_fits, atomic_json, current_platform_name,
    daemon_socket, daemon_status, ensure_private_directory, read_json, record_serve_mcp_groups,
    recover_stale_serve_lease, remote_daemon_command, remote_daemon_command_with_timeout, require_json_file,
    start_daemon, stop_daemon,
};
use crate::serve_parity::bots_and_subagents::{CliBotAvatars, CliBotSpending};
use crate::serve_parity::credentials::InsightCredentials;
use crate::serve_parity::daemon_hooks_remote::daemon_approval_summary;
use crate::serve_parity::mcp_and_oauth::{CliMcpPool, McpAgentToolHandle};

/// Usage string for `aiden serve` (`SERVE_USAGE` in `serve-command.ts`).
pub const SERVE_USAGE: &str =
    "Usage: aiden serve [--no-remote] [--pair lan|tailscale | --no-pair] [--daemon] | serve stop | serve status";

/// Usage string for `aiden hooks` (`HOOKS_USAGE` in `hooks.ts`).
pub const HOOKS_USAGE: &str =
    "Usage: hooks list | approve <id> <digest> | disable <id> | enable <id> | pause | resume | test <id> <digest>";

/// Default timeout for `daemon_remote_summary` (`STATUS_TIMEOUT_MS` = 5 s).
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
/// Default poll interval while waiting on a startup pairing window (`POLL_MS` = 2 s).
pub const PAIRING_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Default Linux `avahi-publish-service` retry interval (`BONJOUR_RETRY_MS` = 30 s).
pub const BONJOUR_RETRY_INTERVAL: Duration = Duration::from_secs(30);
/// Default CLI Remote LAN port (`packages/cli/src/remote.ts`).
pub const DEFAULT_CLI_REMOTE_PORT: u32 = 49_320;
/// Grace period for background hooks to stop on daemon shutdown (`BACKGROUND_STOP_MS`).
const HOOK_BACKGROUND_STOP_TIMEOUT: Duration = Duration::from_secs(2);

const QUIET_ZONE: usize = 4;
const PALETTE_BLACK: u8 = 16;
const PALETTE_WHITE: u8 = 231;
const ANSI_RESET: &str = "\x1b[0m";
const PAIR_TAILSCALE_AGAIN: &str = "then run `aiden remote pair tailscale`.";

/// Transport requested for pairing (`PairTransport`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairTransport {
    /// Local network (LAN).
    Lan,
    /// Tailscale Serve.
    Tailscale,
}

impl PairTransport {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Lan => "LAN",
            Self::Tailscale => "Tailscale",
        }
    }
}

/// Startup pairing preference (`PairTransport | "off"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairOption {
    /// Do not open a startup pairing window (`--no-pair`).
    Off,
    /// Open a pairing window for the given transport.
    Transport(PairTransport),
}

/// Parsed flags for `aiden serve` (`ServeFlags` in `serve-command.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServeFlags {
    /// Whether Remote is enabled (on unless `--no-remote`).
    pub remote: bool,
    /// Whether to spawn a detached background daemon (`--daemon`).
    pub daemon: bool,
    /// Startup pairing preference (defaults to LAN).
    pub pair: PairOption,
    /// True when the caller explicitly passed `--pair lan|tailscale`.
    pub pair_requested: bool,
}

/// Parses `aiden serve` flags (`parseServeFlags` in `serve-command.ts`).
pub fn parse_serve_flags(args: &[String]) -> Result<ServeFlags, String> {
    let mut remote: Option<bool> = None;
    let mut daemon = false;
    let mut pair: Option<PairOption> = None;
    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--remote" || arg == "--no-remote" {
            let value = arg == "--remote";
            if let Some(prev) = remote
                && prev != value
            {
                return Err("Choose one of --remote and --no-remote.".to_owned());
            }
            remote = Some(value);
        } else if arg == "--daemon" {
            daemon = true;
        } else if arg == "--no-pair" || arg == "--pair" || arg.starts_with("--pair=") {
            let parsed = if arg == "--no-pair" {
                Some(PairOption::Off)
            } else {
                let raw = if arg == "--pair" {
                    index += 1;
                    args.get(index).map(String::as_str)
                } else {
                    arg.strip_prefix("--pair=")
                };
                match raw {
                    Some("lan") => Some(PairOption::Transport(PairTransport::Lan)),
                    Some("tailscale") => Some(PairOption::Transport(PairTransport::Tailscale)),
                    _ => None,
                }
            };
            let Some(value) = parsed else {
                return Err("Usage: aiden serve --pair lan|tailscale".to_owned());
            };
            if let Some(prev) = pair
                && prev != value
            {
                return Err("Choose one of --pair lan, --pair tailscale and --no-pair.".to_owned());
            }
            pair = Some(value);
        } else {
            return Err(SERVE_USAGE.to_owned());
        }
        index += 1;
    }
    let pair_requested = matches!(pair, Some(PairOption::Transport(_)));
    if remote == Some(false) && pair_requested {
        return Err("--pair needs Remote. Drop --no-remote.".to_owned());
    }
    if daemon && pair_requested {
        return Err(
            "--pair shows a code in the foreground. After `aiden serve --daemon`, run `aiden remote pair lan|tailscale`."
                .to_owned(),
        );
    }
    Ok(ServeFlags {
        remote: remote != Some(false),
        daemon,
        pair: pair.unwrap_or(PairOption::Transport(PairTransport::Lan)),
        pair_requested,
    })
}

/// Maps a Tailscale setup error code to actionable next-step copy (`tailscaleSetupMessage`).
pub fn tailscale_setup_message(code: &str) -> Option<String> {
    let msg = match code {
        "tailscale_not_installed" => format!(
            "Tailscale is not installed on this server. Install it (https://tailscale.com/download), sign in with `sudo tailscale up`, {PAIR_TAILSCALE_AGAIN}"
        ),
        "tailscale_not_connected" | "tailscale_status_unavailable" => {
            format!("Tailscale is not signed in or not running on this server. Run `sudo tailscale up`, {PAIR_TAILSCALE_AGAIN}")
        }
        "tailscale_https_unavailable" => format!(
            "HTTPS certificates are off for this tailnet. Turn on HTTPS in the Tailscale admin console (DNS, HTTPS Certificates), {PAIR_TAILSCALE_AGAIN}"
        ),
        "tailscale_permission_denied" => format!(
            "Tailscale refused to change Serve settings for this user. Run `sudo tailscale set --operator=$USER` once, {PAIR_TAILSCALE_AGAIN}"
        ),
        "tailscale_funnel_conflict" => format!(
            "Tailscale Funnel is on for HTTPS port 443 on this computer, and Aiden will not put its private route behind a public Funnel. Turn that Funnel off, {PAIR_TAILSCALE_AGAIN}"
        ),
        "tailscale_route_conflict" => "The Tailscale Serve path /api/aiden/v1 on this computer already points somewhere else, so Aiden left it unchanged. If it belongs to another Aiden install that is no longer running, run `aiden remote mode both`, then `aiden remote tailscale-review`, then `aiden remote tailscale-takeover <token>` with the token it prints; otherwise remove that route yourself (`tailscale serve status` shows it). Then run `aiden remote pair tailscale`.".to_owned(),
        "tailscale_route_live" => "Another running Aiden install owns the Tailscale Serve path /api/aiden/v1 on this computer. Stop it (or pair through it) before pairing this server over Tailscale.".to_owned(),
        "tailscale_reconciliation_required" => {
            format!("A previous Tailscale route change did not report its outcome. Run `aiden remote tailscale-reconcile`, {PAIR_TAILSCALE_AGAIN}")
        }
        "tailscale_route_outcome_unknown"
        | "tailscale_route_verification_failed"
        | "tailscale_route_recovery_failed" => format!(
            "Tailscale did not confirm Aiden's route change, so Aiden saved nothing. Run `aiden remote tailscale-reconcile` to check what Tailscale did, {PAIR_TAILSCALE_AGAIN}"
        ),
        "tailscale_route_busy" => {
            format!("Another Aiden install on this computer is changing the Tailscale route right now. Wait a moment, {PAIR_TAILSCALE_AGAIN}")
        }
        "tailscale_ownership_commit_failed" => format!(
            "Aiden could not save its Tailscale route settings, so it put the route back as it was. Check that Aiden's data folder is writable, {PAIR_TAILSCALE_AGAIN}"
        ),
        "tailscale_status_invalid" | "tailscale_status_invalid_response" => format!(
            "Tailscale gave an answer Aiden could not read. Check that `tailscale status` works and Tailscale is up to date, {PAIR_TAILSCALE_AGAIN}"
        ),
        _ => return None,
    };
    Some(msg)
}

/// Maps any Tailscale error code (known or unknown `tailscale_*`) to a helpful setup message
/// (`withTailscaleSetupMessage`).
pub fn with_tailscale_setup_message(message: &str) -> String {
    if let Some(known) = tailscale_setup_message(message) {
        return known;
    }
    let is_code = Regex::new(r"^tailscale_[a-z_]+$").is_ok_and(|re| re.is_match(message));
    if is_code {
        return format!(
            "Tailscale setup did not finish ({message}). `aiden remote check` shows which step is missing; pairing over the local network (`aiden remote pair lan`) still works."
        );
    }
    message.to_owned()
}

/// Tailscale node readiness snapshot (`AidenTailscaleConnectionStatus` subset).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailscaleNodeInfo {
    /// Whether the Tailscale CLI is installed.
    pub installed: bool,
    /// Tailnet DNS name when signed in.
    pub dns_name: Option<String>,
    /// Whether HTTPS certificates are enabled on the tailnet.
    pub https_available: Option<bool>,
    /// Optional error code (`not_installed`, `not_connected`, etc.).
    pub error_code: Option<String>,
}

/// Subset of Remote service status inspected by [`connect_tailscale_transport`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailscaleServiceStatus {
    /// `"lan"`, `"tailscale"`, or `"both"`.
    pub connection_mode: String,
    /// Whether the Aiden Tailscale Serve route is connected.
    pub tailscale_connected: bool,
    /// Optional Tailscale error code (e.g. `"permission_denied"`).
    pub tailscale_error_code: Option<String>,
}

/// Port for querying the local Tailscale node status.
pub trait TailscaleNodePort: Send + Sync {
    /// Reads the Tailscale node status.
    fn status(&self) -> BoxFut<'_, Result<TailscaleNodeInfo, String>>;
}

/// Port for the Remote service operations required by Tailscale transport setup and pairing.
pub trait TailscalePairingServicePort: Send + Sync {
    /// Reads current Remote status.
    fn status(&self) -> BoxFut<'_, Result<TailscaleServiceStatus, String>>;
    /// Changes Remote connection mode (`"lan"`, `"tailscale"`, or `"both"`).
    fn set_connection_mode(&self, mode: &str) -> BoxFut<'_, Result<(), String>>;
    /// Connects the Aiden Tailscale Serve route.
    fn connect_tailscale(&self) -> BoxFut<'_, Result<(), String>>;
    /// Opens a pairing window for `transport`.
    fn begin_pairing(&self, transport: &str) -> BoxFut<'_, Result<Value, String>>;
}

/// Prepares Tailscale reachability without disturbing foreign routes, restoring the previous
/// connection mode if connecting Serve fails (`connectTailscaleTransport`).
pub async fn connect_tailscale_transport(
    service: &dyn TailscalePairingServicePort,
    tailscale: &dyn TailscaleNodePort,
    mode: Option<&str>,
) -> Result<(), String> {
    let before = service.status().await.map_err(|e| with_tailscale_setup_message(&e))?;
    let target = mode.unwrap_or(if before.connection_mode == "lan" { "both" } else { before.connection_mode.as_str() });
    if before.tailscale_connected && before.connection_mode == target {
        return Ok(());
    }
    if !before.tailscale_connected {
        let node = tailscale.status().await.map_err(|e| with_tailscale_setup_message(&e))?;
        let blocked = if !node.installed {
            Some("tailscale_not_installed".to_owned())
        } else if let Some(ref code) = node.error_code {
            Some(format!("tailscale_{code}"))
        } else if node.dns_name.as_deref().unwrap_or("").is_empty() {
            Some("tailscale_not_connected".to_owned())
        } else if node.https_available != Some(true) {
            Some("tailscale_https_unavailable".to_owned())
        } else {
            None
        };
        if let Some(code) = blocked {
            return Err(with_tailscale_setup_message(&code));
        }
    }
    let changed = before.connection_mode != target;
    let attempt: Result<(), String> = async {
        if changed {
            service.set_connection_mode(target).await?;
        }
        if !service.status().await?.tailscale_connected {
            service.connect_tailscale().await?;
        }
        if service.status().await?.tailscale_error_code.as_deref() == Some("permission_denied") {
            return Err("tailscale_permission_denied".to_owned());
        }
        Ok(())
    }
    .await;
    if let Err(err) = attempt {
        if changed {
            drop(service.set_connection_mode(&before.connection_mode).await);
        }
        return Err(with_tailscale_setup_message(&err));
    }
    Ok(())
}

/// Prepares Tailscale transport if needed and opens a Tailscale pairing window (`beginTailscalePairing`).
pub async fn begin_tailscale_pairing(
    service: &dyn TailscalePairingServicePort,
    tailscale: &dyn TailscaleNodePort,
) -> Result<Value, String> {
    connect_tailscale_transport(service, tailscale, None).await?;
    service.begin_pairing("tailscale").await.map_err(|e| with_tailscale_setup_message(&e))
}

/// Renders `payload` as ANSI 256-color half-block rows (palette 16 black on palette 231 white,
/// 4-module quiet zone, low error correction) (`renderQrRows` in `pairing-display.ts`).
pub fn render_qr_rows(payload: &str) -> Result<Vec<String>, String> {
    let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::L).map_err(|e| e.to_string())?;
    let size = code.width();
    let span = size + QUIET_ZONE * 2;
    let color_at = |row: usize, col: usize| -> u8 {
        if row >= QUIET_ZONE && col >= QUIET_ZONE {
            let r = row - QUIET_ZONE;
            let c = col - QUIET_ZONE;
            if r < size && c < size && code[(c, r)] == Color::Dark {
                return PALETTE_BLACK;
            }
        }
        PALETTE_WHITE
    };
    let mut rows = Vec::with_capacity(span.div_ceil(2));
    let mut row = 0usize;
    while row < span {
        let mut line = String::new();
        let mut foreground: Option<u8> = None;
        let mut background: Option<u8> = None;
        for col in 0..span {
            let top = color_at(row, col);
            let bottom = if row + 1 < span { color_at(row + 1, col) } else { PALETTE_WHITE };
            if background != Some(bottom) {
                line.push_str(&format!("\x1b[48;5;{bottom}m"));
                background = Some(bottom);
            }
            if top == bottom {
                line.push(' ');
                continue;
            }
            if foreground != Some(top) {
                line.push_str(&format!("\x1b[38;5;{top}m"));
                foreground = Some(top);
            }
            line.push('▀');
        }
        line.push_str(ANSI_RESET);
        rows.push(line);
        row += 2;
    }
    Ok(rows)
}

/// Character width of one rendered QR row (`qrWidth` in `pairing-display.ts`).
pub fn qr_width(payload: &str) -> Result<usize, String> {
    let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::L).map_err(|e| e.to_string())?;
    Ok(code.width() + QUIET_ZONE * 2)
}

/// Bootstrap fields rendered in the terminal pairing card.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingBootstrapDisplay {
    /// Pairing endpoint URL.
    #[serde(default)]
    pub endpoint: Option<String>,
    /// Server SPKI pin (`sha256/...`).
    #[serde(default)]
    pub server_spki_sha256: Option<String>,
    /// RFC-3339 expiry timestamp.
    #[serde(default)]
    pub expires_at: Option<String>,
}

/// Pairing payload shape rendered by [`render_pairing_terminal`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingDisplay {
    /// Pairing session id.
    #[serde(default)]
    pub session_id: String,
    /// Serialized `aiden-pairing-v1` QR payload.
    #[serde(default)]
    pub qr_payload: Option<String>,
    /// Manual setup code (`XXXXX-XXXXX-XXXXX-XXXXX`).
    #[serde(default)]
    pub manual_code: Option<String>,
    /// Bootstrap metadata.
    #[serde(default)]
    pub bootstrap: PairingBootstrapDisplay,
}

/// Options for [`render_pairing_terminal`].
#[derive(Debug, Clone, Copy, Default)]
pub struct PairingTerminalOptions {
    /// Terminal column width; if narrower than [`qr_width`], the QR is omitted instead of wrapping.
    pub columns: Option<usize>,
    /// Current wall-clock time in epoch ms (defaults to `SystemClock::new().now_ms()`).
    pub now_ms: Option<i64>,
}

fn is_tailscale_endpoint(endpoint: Option<&str>) -> bool {
    let Some(endpoint) = endpoint else {
        return false;
    };
    url::Url::parse(endpoint).ok().and_then(|u| u.host_str().map(|h| h.ends_with(".ts.net"))).unwrap_or(false)
}

fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let dt = OffsetDateTime::parse(text, &Rfc3339).ok()?;
    let nanos = dt.unix_timestamp_nanos();
    i64::try_from(nanos / 1_000_000).ok()
}

/// Renders the pairing QR, endpoint, setup code, certificate verification fingerprint, and
/// expiry countdown for an interactive terminal (`renderPairingTerminal` in `pairing-display.ts`).
pub fn render_pairing_terminal(pairing: &PairingDisplay, options: PairingTerminalOptions) -> Option<String> {
    let qr_payload = pairing.qr_payload.as_deref().filter(|s| !s.is_empty())?;
    let endpoint = pairing.bootstrap.endpoint.as_deref().filter(|s| !s.is_empty());
    let tailscale = is_tailscale_endpoint(endpoint);
    let mut lines = vec![
        String::new(),
        if tailscale { "Pair over Tailscale".to_owned() } else { "Pair on this local network".to_owned() },
        String::new(),
    ];
    let width = qr_width(qr_payload).ok()?;
    if let Some(columns) = options.columns
        && columns > 0
        && columns < width
    {
        let transport_word = if tailscale { "tailscale" } else { "lan" };
        lines.push(format!(
            "The QR code needs a window at least {width} characters wide, and this one is {columns}. Widen the window and run `aiden remote pair {transport_word}` for a new code, or enter the address and setup code below by hand."
        ));
    } else {
        let qr_rows = render_qr_rows(qr_payload).ok()?;
        lines.extend(qr_rows);
    }
    lines.push(String::new());
    if let Some(endpoint) = endpoint {
        lines.push(if tailscale { "Private address:".to_owned() } else { "Nearby address:".to_owned() });
        lines.push(endpoint.to_owned());
        lines.push(String::new());
    }
    if let Some(manual_code) = pairing.manual_code.as_deref().filter(|s| !s.is_empty()) {
        lines.push("Setup code:".to_owned());
        lines.push(manual_code.to_owned());
        lines.push(String::new());
    }
    if let Some(pin) = pairing.bootstrap.server_spki_sha256.as_deref().filter(|s| !s.is_empty()) {
        let chars: Vec<char> = pin.chars().collect();
        let slice: String = if chars.len() >= 9 {
            chars[chars.len() - 9..chars.len() - 1].iter().collect()
        } else if chars.len() > 1 {
            chars[..chars.len() - 1].iter().collect()
        } else {
            pin.to_owned()
        };
        lines.push(format!("Verification: {}", slice.to_ascii_uppercase()));
    }
    let connection = if tailscale { "private address" } else { "nearby address" };
    let how = format!(
        "Open pairing in Aiden On The Go. On iPhone or iPad, choose Add Computer. Scan the QR code if shown, or enter the {connection} and setup code.{}",
        if tailscale { "" } else { " Your phone must be on the same network as this computer." }
    );
    if let Some(expires_ms) = pairing.bootstrap.expires_at.as_deref().and_then(parse_rfc3339_ms) {
        let now_ms = options.now_ms.unwrap_or_else(|| SystemClock::new().now_ms());
        let diff_ms = (expires_ms - now_ms).max(0);
        let seconds = (diff_ms + 999) / 1_000;
        lines.push(format!("{how} The code expires in {}m {}s.", seconds / 60, seconds % 60));
    } else {
        lines.push(how);
    }
    Some(lines.join("\n"))
}

/// Sink callback receiving UTF-8 output chunks (used for stdout/stderr capture without mutating
/// process-global file descriptors).
pub type OutputSink = Arc<dyn Fn(&str) + Send + Sync>;

/// Linux/macOS CLI Bonjour publisher (`bonjourPublisher` in `packages/cli/src/remote.ts`).
///
/// On macOS (`"darwin"`), delegates to [`SystemBonjour`] (`/usr/bin/dns-sd`). On Linux, spawns
/// `avahi-publish-service`, warns once when it exits (e.g. `avahi-daemon` not running yet at
/// boot), retries every `retry_interval`, and stops cleanly when Remote stops.
pub struct CliBonjourPublisher {
    platform: String,
    retry_interval: Duration,
    env: EnvSnapshot,
    warn: OutputSink,
    darwin: SystemBonjour,
    state: Arc<CliBonjourState>,
}

struct CliBonjourState {
    generation: AtomicU64,
    cancel: Mutex<Option<CancellationToken>>,
}

impl CliBonjourPublisher {
    /// Creates a new publisher for `platform` (`"darwin"` or `"linux"`).
    pub fn new(retry_interval: Duration, platform: impl Into<String>, env: EnvSnapshot, warn: OutputSink) -> Self {
        Self {
            platform: platform.into(),
            retry_interval,
            env,
            warn,
            darwin: SystemBonjour::default(),
            state: Arc::new(CliBonjourState { generation: AtomicU64::new(0), cancel: Mutex::new(None) }),
        }
    }

    /// Starts advertising `input`.
    pub async fn start_discovery(&self, input: BonjourInput) -> Result<(), String> {
        if self.platform == "darwin" {
            let noop: BonjourFailure = Arc::new(|_| {});
            return self.darwin.start(input, noop).await;
        }
        self.stop_discovery();
        let ours = self.state.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let stop_token = CancellationToken::new();
        *self.state.cancel.lock().unwrap_or_else(PoisonError::into_inner) = Some(stop_token.clone());

        let host = input
            .hostname
            .clone()
            .unwrap_or_else(|| format!("{}.local", RealHost.hostname().trim_end_matches(".local")));
        let retry_interval = self.retry_interval;
        let env = self.env.clone();
        let warn = Arc::clone(&self.warn);
        let state = Arc::clone(&self.state);
        let display_name = input.display_name.clone();
        let port_str = input.port.to_string();
        let instance_arg = format!("instance={}", input.instance_id);

        let initial_spawn = spawn_avahi(&display_name, &port_str, &instance_arg, &env);
        match initial_spawn {
            Err(err) => {
                let line = if err.kind() == std::io::ErrorKind::NotFound {
                    format!(
                        "aiden: avahi-publish-service is not installed, so phones will not discover this server. LAN pairing still needs {host} to resolve on the phone's network; if no mDNS responder answers for it, install one (`sudo apt install avahi-daemon avahi-utils`) or pair over Tailscale with `aiden remote pair tailscale`.\n"
                    )
                } else {
                    format!(
                        "aiden: Local network discovery could not start ({err}). LAN pairing needs {host} to resolve on the phone's network; otherwise pair over Tailscale with `aiden remote pair tailscale`.\n"
                    )
                };
                warn(&line);
                return Ok(());
            }
            Ok(first_child) => {
                tokio::spawn(async move {
                    let mut current = first_child;
                    let mut warned_exit = false;
                    loop {
                        let exit_status = tokio::select! {
                            () = stop_token.cancelled() => {
                                drop(current.kill().await);
                                drop(current.wait().await);
                                return;
                            }
                            status = current.wait() => status,
                        };
                        if state.generation.load(Ordering::SeqCst) != ours || stop_token.is_cancelled() {
                            return;
                        }
                        if !warned_exit {
                            warned_exit = true;
                            let code = exit_status
                                .ok()
                                .and_then(|s| s.code())
                                .map_or_else(|| "null".to_owned(), |c| c.to_string());
                            warn(&format!(
                                "aiden: avahi-publish-service exited (code {code}), usually because avahi-daemon is not running, so {host} may not resolve and phones cannot pair over LAN. Aiden keeps retrying every {}s. Start it (`sudo apt install avahi-daemon && sudo systemctl enable --now avahi-daemon`), or pair over Tailscale with `aiden remote pair tailscale`.\n",
                                (retry_interval.as_millis() + 500) / 1_000
                            ));
                        }
                        tokio::select! {
                            () = stop_token.cancelled() => return,
                            () = sleep(retry_interval) => {}
                        }
                        if state.generation.load(Ordering::SeqCst) != ours || stop_token.is_cancelled() {
                            return;
                        }
                        match spawn_avahi(&display_name, &port_str, &instance_arg, &env) {
                            Ok(next) => current = next,
                            Err(err) => {
                                warn(&format!("aiden: Local network discovery could not start ({err}).\n"));
                                return;
                            }
                        }
                    }
                });
            }
        }
        Ok(())
    }

    /// Stops advertising and cancels retries.
    pub fn stop_discovery(&self) {
        if self.platform == "darwin" {
            self.darwin.stop();
            return;
        }
        self.state.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(token) = self.state.cancel.lock().unwrap_or_else(PoisonError::into_inner).take() {
            token.cancel();
        }
    }
}

fn spawn_avahi(
    display_name: &str,
    port_str: &str,
    instance_arg: &str,
    env: &EnvSnapshot,
) -> std::io::Result<tokio::process::Child> {
    let mut cmd = TokioCommand::new("avahi-publish-service");
    cmd.args([display_name, "_aiden-agent._tcp", port_str, "v=1", instance_arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear();
    for (k, v) in env.iter() {
        cmd.env(k, v);
    }
    cmd.spawn()
}

impl BonjourPublisher for CliBonjourPublisher {
    fn start(&self, input: BonjourInput, _on_unexpected_failure: BonjourFailure) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async move { self.start_discovery(input).await })
    }

    fn stop(&self) {
        self.stop_discovery();
    }
}

/// No-op Bonjour publisher for headless test environments that should not spawn host mDNS tools.
#[derive(Debug, Default)]
pub struct NoopBonjour;

impl BonjourPublisher for NoopBonjour {
    fn start(&self, _input: BonjourInput, _on_unexpected_failure: BonjourFailure) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn stop(&self) {}
}

/// Queries the running daemon's Remote summary (`daemonRemoteSummary` in `serve-command.ts`).
///
/// Returns `{ "on": false }` when Remote is off, or `{ "on": "unknown", "error": ... }` if the
/// daemon does not answer within `timeout_budget`.
pub async fn daemon_remote_summary(agent_dir: &Path, timeout_budget: Duration, env: &EnvSnapshot) -> Value {
    match remote_daemon_command_with_timeout(agent_dir, "serve", &["status".to_owned()], timeout_budget, env).await {
        Ok(reply) => reply.get("remote").cloned().unwrap_or_else(|| json!({ "on": false })),
        Err(err) => {
            let message = if err.message.contains("timed out") {
                format!("The server did not answer within {}s.", timeout_budget.as_secs_f64())
            } else {
                err.message
            };
            json!({ "on": "unknown", "error": message })
        }
    }
}

/// Async probe waiting for a Tailscale Serve endpoint to begin answering HTTPS.
pub type WaitForTailscaleAddressFn = Arc<dyn Fn(String, CancellationToken) -> BoxFut<'static, bool> + Send + Sync>;

/// Options for [`show_startup_pairing`].
pub struct StartupPairingOptions {
    /// Stdout writer sink.
    pub out: OutputSink,
    /// Stderr writer sink.
    pub err: OutputSink,
    /// Terminal column width (optional).
    pub columns: Option<usize>,
    /// Polling interval for `remote pair-status` (defaults to [`PAIRING_POLL_INTERVAL`]).
    pub poll_interval: Duration,
    /// Optional custom wait-for-Tailscale-address probe.
    pub wait_for_tailscale_address: Option<WaitForTailscaleAddressFn>,
}

impl Default for StartupPairingOptions {
    fn default() -> Self {
        Self {
            out: Arc::new(|text| {
                print!("{text}");
            }),
            err: Arc::new(|text| {
                eprint!("{text}");
            }),
            columns: None,
            poll_interval: PAIRING_POLL_INTERVAL,
            wait_for_tailscale_address: None,
        }
    }
}

async fn wait_cancellable(duration: Duration, stop: &CancellationToken) {
    tokio::select! {
        () = stop.cancelled() => {}
        () = sleep(duration) => {}
    }
}

/// Runs `remote tailscale-prepare` and checks the Tailscale address before opening a Tailscale
/// pairing window (`prepareTailscalePairing` + `checkTailscaleAddress` in `reachability.ts`).
pub async fn prepare_tailscale_pairing(
    agent_dir: &Path,
    stop: &CancellationToken,
    options: &StartupPairingOptions,
    env: &EnvSnapshot,
) -> Result<(), String> {
    let prepared = match remote_daemon_command(agent_dir, "remote", &["tailscale-prepare".to_owned()], env).await {
        Ok(val) => Some(val),
        Err(err) => {
            if err.message.starts_with("Usage: remote ") {
                return Ok(());
            }
            return Err(err.message);
        }
    };
    if stop.is_cancelled() {
        return Ok(());
    }
    let known_endpoint = prepared
        .as_ref()
        .filter(|v| v.get("tailscaleConnected").and_then(Value::as_bool) == Some(true))
        .and_then(|v| v.get("tailscaleEndpoint").and_then(Value::as_str))
        .map(str::to_owned);
    let endpoint = if let Some(ep) = known_endpoint {
        Some(ep)
    } else {
        match remote_daemon_command_with_timeout(
            agent_dir,
            "remote",
            &["status".to_owned()],
            Duration::from_secs(20),
            env,
        )
        .await
        {
            Ok(status) if status.get("tailscaleConnected").and_then(Value::as_bool) == Some(true) => {
                status.get("tailscaleEndpoint").and_then(Value::as_str).map(str::to_owned)
            }
            _ => None,
        }
    };
    let Some(endpoint) = endpoint else {
        return Ok(());
    };
    if stop.is_cancelled() {
        return Ok(());
    }
    (options.out)(&format!(
        "Checking that {endpoint} answers. The first time can take up to a minute while Tailscale gets its HTTPS certificate.\n"
    ));
    let answered = match &options.wait_for_tailscale_address {
        Some(wait_fn) => wait_fn(endpoint.clone(), stop.clone()).await,
        None => crate::reachability::wait_for_tailscale_address(&endpoint, stop.clone(), 60_000).await,
    };
    if !answered && !stop.is_cancelled() {
        (options.err)(&format!(
            "aiden: {endpoint} did not answer yet. The code below still works once it does; `aiden remote check` shows what is missing.\n"
        ));
    }
    Ok(())
}

/// Opens one pairing window through the running daemon's control socket, renders its QR/manual
/// code to `out`, and watches `remote pair-status` until paired, failed, expired, or cancelled
/// (`showStartupPairing` in `serve-command.ts`).
pub async fn show_startup_pairing(
    agent_dir: &Path,
    requested: Option<PairTransport>,
    stop: CancellationToken,
    options: StartupPairingOptions,
    env: &EnvSnapshot,
) -> Option<String> {
    let mode = if requested.is_some() {
        None
    } else {
        daemon_remote_summary(agent_dir, STATUS_TIMEOUT, env)
            .await
            .get("connectionMode")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let guessed = requested.is_none() && mode.is_none();
    let transport = requested.unwrap_or_else(|| {
        if mode.as_deref() == Some("tailscale") { PairTransport::Tailscale } else { PairTransport::Lan }
    });
    if stop.is_cancelled() {
        return None;
    }

    let pairing_value = async {
        if transport == PairTransport::Tailscale {
            prepare_tailscale_pairing(agent_dir, &stop, &options, env).await?;
            if stop.is_cancelled() {
                return Err(String::new());
            }
        }
        remote_daemon_command(agent_dir, "remote", &["pair".to_owned(), transport.as_str().to_owned()], env)
            .await
            .map_err(|e| e.message)
    }
    .await;

    let pairing_value = match pairing_value {
        Ok(value) => value,
        Err(raw_msg) => {
            if !stop.is_cancelled() {
                let message = format!("{}.", raw_msg.trim_end_matches('.'));
                let retry = if guessed {
                    " Run `aiden remote pair lan` or `aiden remote pair tailscale` to try again."
                } else if transport == PairTransport::Lan {
                    " Run `aiden remote pair lan` to try again."
                } else {
                    ""
                };
                (options.err)(&format!(
                    "aiden: Could not open a {} pairing window. {message}{retry}\n",
                    transport.label()
                ));
            }
            return None;
        }
    };

    let pairing: PairingDisplay = serde_json::from_value(pairing_value).ok()?;
    let session_id = pairing.session_id.clone();
    if stop.is_cancelled() {
        return Some(session_id);
    }
    let rendered =
        render_pairing_terminal(&pairing, PairingTerminalOptions { columns: options.columns, now_ms: None })?;
    if stop.is_cancelled() {
        return Some(session_id);
    }
    (options.out)(&format!("{rendered}\n"));

    let Some(expires_ms) = pairing.bootstrap.expires_at.as_deref().and_then(parse_rfc3339_ms) else {
        return Some(session_id);
    };
    while !stop.is_cancelled() {
        let now_ms = SystemClock::new().now_ms();
        let remaining_ms = u64::try_from((expires_ms - now_ms).max(0)).unwrap_or(0);
        let step = options.poll_interval.min(Duration::from_millis(remaining_ms));
        wait_cancellable(step, &stop).await;
        if stop.is_cancelled() {
            return Some(session_id);
        }
        let Ok(status) = remote_daemon_command(agent_dir, "remote", &["pair-status".to_owned()], env).await else {
            return Some(session_id);
        };
        if stop.is_cancelled() {
            return Some(session_id);
        }
        if status.get("sessionId").and_then(Value::as_str) != Some(session_id.as_str()) {
            return Some(session_id);
        }
        match status.get("state").and_then(Value::as_str) {
            Some("failed") => {
                (options.err)(&format!(
                    "aiden: Pairing failed. Run `aiden remote pair {}` to try again.\n",
                    transport.as_str()
                ));
                return Some(session_id);
            }
            Some("paired") => {
                (options.out)(
                    "A device paired. Run `aiden remote pair lan` (or `aiden remote pair tailscale`) to add another.\n",
                );
                return Some(session_id);
            }
            Some("expired") => {
                (options.out)(
                    "The pairing code expired. Run `aiden remote pair lan` (or `aiden remote pair tailscale`) for a new code.\n",
                );
                return Some(session_id);
            }
            _ => {
                if SystemClock::new().now_ms() >= expires_ms {
                    (options.out)(
                        "The pairing code expired. Run `aiden remote pair lan` (or `aiden remote pair tailscale`) for a new code.\n",
                    );
                    return Some(session_id);
                }
            }
        }
    }
    Some(session_id)
}

/// Usage string for `aiden schedule` (`SCHEDULE_USAGE` in `schedules.ts`).
pub const SCHEDULE_USAGE: &str = "Usage: schedule list|status | save <json-file> | preview <cron> [timezone] | runs|notifications [since-ms]|run|pause|resume|remove <id>";

/// Usage string for `aiden apps` (`CLI_APPS_USAGE` in `apps.ts`).
pub const CLI_APPS_USAGE: &str =
    "Usage: apps list | connect <name> [--access read|supervised] | revoke <app-id> | on | off";

/// Default loopback port for Aiden's local MCP server (`CLI_MCP_DEFAULT_PORT` in `apps-display.ts`).
pub const CLI_MCP_DEFAULT_PORT: u16 = 49_500;

/// Owner audience id used by CLI Bot commands (`CLI_BOT_OWNER_AUDIENCE_ID` in `bots.ts`).
pub const CLI_BOT_OWNER_AUDIENCE_ID: &str = "cli:local";

/// Maximum characters printed for stdout/stderr of `aiden hooks test` (`TEST_OUTPUT_CHARS`).
const HOOK_TEST_OUTPUT_CHARS: usize = 4_000;

/// Retired model-scoring files removed by [`clean_up_retired_insights`].
const RETIRED_INSIGHT_FILES: &[&str] = &["aa-insights.json", "openrouter-insights.json"];
/// Retired model-scoring credential keys removed by [`clean_up_retired_insights`].
const RETIRED_INSIGHT_CREDENTIAL_IDS: &[&str] = &["aa", "openrouter"];

fn aiden_json_to_serde(value: &aiden_json::Value) -> Value {
    let text = aiden_json::to_string(value);
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

fn serde_to_aiden_json(value: &Value) -> aiden_json::Value {
    aiden_json::parse(&value.to_string()).unwrap_or(aiden_json::Value::Null)
}

fn format_rfc3339_ms(ms: i64) -> String {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .ok()
        .and_then(|dt| dt.format(&Rfc3339).ok())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_owned())
}

fn ensure_private_dir_0700(dir: &Path) -> Result<(), String> {
    if dir.exists() {
        let meta = fs::symlink_metadata(dir).map_err(|e| format!("Cannot inspect {}: {e}", dir.display()))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!("Expected private directory at {}.", dir.display()));
        }
        drop(fs::set_permissions(dir, fs::Permissions::from_mode(0o700)));
        return Ok(());
    }
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    drop(fs::set_permissions(dir, fs::Permissions::from_mode(0o700)));
    Ok(())
}

struct ExclusiveLockGuard(fs::File);

impl Drop for ExclusiveLockGuard {
    fn drop(&mut self) {
        flock(&self.0, FlockOperation::Unlock).ok();
    }
}

fn with_exclusive_file_lock<T>(path: &Path, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if let Some(parent) = path.parent() {
        ensure_private_dir_0700(parent)?;
    }
    let mut lock_os = path.as_os_str().to_os_string();
    lock_os.push(".lock");
    let lock_path = PathBuf::from(lock_os);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
        .map_err(|e| format!("Cannot open lock {}: {e}", lock_path.display()))?;
    flock(&file, FlockOperation::LockExclusive).map_err(|e| format!("Cannot lock {}: {e}", lock_path.display()))?;
    let _guard = ExclusiveLockGuard(file);
    work()
}

/// Delete-only cleanup of what the retired `aiden insights` command stored: `aa-insights.json`,
/// `openrouter-insights.json`, and the `aa` / `openrouter` keys in `credentials/insights.json`
/// (`cleanUpRetiredInsights` in `packages/cli/src/credentials.ts`). Never fails or makes network calls.
pub async fn clean_up_retired_insights(agent_dir: &Path) {
    for file_name in RETIRED_INSIGHT_FILES {
        let target = agent_dir.join(file_name);
        if let Err(err) = fs::remove_file(&target)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            // Quiet by design: retried on next start.
        }
    }
    let insights_creds = agent_dir.join("credentials").join("insights.json");
    if !insights_creds.exists() {
        return;
    }
    drop(with_exclusive_file_lock(&insights_creds, || {
        let Ok(Some(mut doc)) = read_json::<Value>(&insights_creds) else {
            return Ok(());
        };
        let mut changed = false;
        if let Some(obj) = doc.as_object_mut() {
            for key in RETIRED_INSIGHT_CREDENTIAL_IDS {
                if obj.remove(*key).is_some() {
                    changed = true;
                }
            }
            if let Some(nested) = obj.get_mut("credentials").and_then(Value::as_object_mut) {
                for key in RETIRED_INSIGHT_CREDENTIAL_IDS {
                    if nested.remove(*key).is_some() {
                        changed = true;
                    }
                }
            }
        }
        if changed {
            atomic_json(&insights_creds, &doc)?;
        }
        Ok(())
    }));
}

/// Reads the macOS Bonjour local hostname via `scutil --get LocalHostName` (2 s timeout).
async fn read_macos_local_hostname() -> Result<String, String> {
    let run = TokioCommand::new("scutil")
        .args(["--get", "LocalHostName"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    let output = timeout(Duration::from_secs(2), run)
        .await
        .map_err(|_| "scutil timed out".to_owned())?
        .map_err(|e| format!("scutil failed: {e}"))?;
    if !output.status.success() {
        return Err("scutil returned non-zero status".to_owned());
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if name.is_empty() {
        return Err("scutil returned empty LocalHostName".to_owned());
    }
    Ok(name)
}

/// JSON file-backed [`StateStorage`] for `<agentDir>/remote.json`.
struct CliRemoteStateStorage {
    path: PathBuf,
    default_doc: StateDocument,
}

impl StateStorage for CliRemoteStateStorage {
    fn load(&self) -> BoxFut<'_, aiden_remote_host::HostResult<aiden_json::Value>> {
        Box::pin(async move {
            match fs::read_to_string(&self.path) {
                Ok(text) => aiden_json::parse(&text).map_err(|e| HostError::msg(e.to_string())),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(self.default_doc.to_value()),
                Err(err) => Err(HostError::msg(format!("Cannot read {}: {err}", self.path.display()))),
            }
        })
    }

    fn save(&self, document: aiden_json::Value) -> BoxFut<'_, aiden_remote_host::HostResult<()>> {
        Box::pin(async move {
            let text = aiden_json::to_string(&document);
            let parsed: Value = serde_json::from_str(&text).map_err(|e| HostError::msg(e.to_string()))?;
            atomic_json(&self.path, &parsed).map_err(HostError::msg)
        })
    }
}

/// Bridges [`StateRegistry`] pending Tailscale route outcomes to [`TailscaleController`].
struct StateTailscaleOutcomeStore {
    state: Arc<StateRegistry>,
}

impl TailscaleOutcomeStore for StateTailscaleOutcomeStore {
    fn begin(&self, outcome: PendingRouteOutcome) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async move {
            let mut obj = aiden_json::Object::new();
            obj.insert("operation", outcome.operation.into());
            obj.insert("target", outcome.target.into());
            if let Some(prev) = outcome.previous_target {
                obj.insert("previousTarget", prev.into());
            }
            obj.insert("beforeFingerprint", outcome.before_fingerprint.into());
            obj.insert("preservedFingerprint", outcome.preserved_fingerprint.into());
            obj.insert("normalizeListenerScaffolding", outcome.normalize_listener_scaffolding.into());
            obj.insert("createdAt", (outcome.created_at as f64).into());
            self.state.begin_tailscale_pending_outcome(&aiden_json::Value::Object(obj)).await.map_err(|e| e.to_string())
        })
    }

    fn snapshot(&self) -> BoxFut<'_, Result<Option<PendingRouteOutcome>, String>> {
        Box::pin(async move {
            let doc = self.state.snapshot().await.map_err(|e| e.to_string())?;
            let Some(obj) = doc.tailscale_pending_outcome else {
                return Ok(None);
            };
            let operation = obj.get("operation").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned();
            let target = obj.get("target").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned();
            let previous_target = obj.get("previousTarget").and_then(aiden_json::Value::as_str).map(str::to_owned);
            let before_fingerprint =
                obj.get("beforeFingerprint").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned();
            let preserved_fingerprint =
                obj.get("preservedFingerprint").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned();
            let normalize_listener_scaffolding =
                obj.get("normalizeListenerScaffolding").and_then(aiden_json::Value::as_bool).unwrap_or(false);
            let created_at = obj.get("createdAt").and_then(aiden_json::Value::as_i64).unwrap_or(0);
            Ok(Some(PendingRouteOutcome {
                operation,
                target,
                previous_target,
                before_fingerprint,
                preserved_fingerprint,
                normalize_listener_scaffolding,
                created_at,
            }))
        })
    }

    fn commit(&self, ownership: Option<TailscaleOwnership>) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async move {
            let converted =
                ownership.map(|o| aiden_remote_host::state::TailscaleOwnership { path: o.path, target: o.target });
            self.state.commit_tailscale_outcome(converted).await.map_err(|e| e.to_string())
        })
    }

    fn clear(&self) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async move { self.state.clear_tailscale_pending_outcome().await.map_err(|e| e.to_string()) })
    }
}

fn build_default_tailscale(state: Arc<StateRegistry>, clock: Arc<dyn aiden_core::Clock>) -> Arc<dyn TailscalePort> {
    let runner = SystemTailscaleRunner::detect(current_platform_name());
    let now_clock = Arc::clone(&clock);
    let controller = TailscaleController::new(
        runner,
        ControllerOptions {
            now: Arc::new(move || now_clock.now_ms()),
            outcome_store: Some(Arc::new(StateTailscaleOutcomeStore { state })),
            ..ControllerOptions::default()
        },
    );
    Arc::new(controller)
}

// =================================================================================================
// Workspace registry & application (`packages/cli/src/workspaces.ts`, `workspace-application.ts`)
// =================================================================================================

/// Computes the deterministic CLI workspace id `cli-<sha256(folder)[..24]>` (`workspaceId` in `workspaces.ts`).
pub fn cli_workspace_id(canonical_folder: &str) -> String {
    let hash = Sha256::digest(canonical_folder.as_bytes());
    let hex: String = hash.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("cli-{hex}")
}

fn validate_access_tier(tier: &str) -> Result<&'static str, String> {
    match tier {
        "full" => Ok("full"),
        "ask" => Ok("ask"),
        "none" => Ok("none"),
        _ => Err("Invalid workspace access tier.".to_owned()),
    }
}

/// Workspace record persisted in `<agentDir>/workspaces.json` (matches TS `CliWorkspace` and
/// `daemon_turns::CliWorkspace`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CliWorkspaceRecord {
    id: String,
    name: String,
    folder_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    canonical_path: Option<String>,
    access: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scratch: Option<bool>,
    #[serde(default)]
    created_at: i64,
    #[serde(default)]
    updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memory_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    managed_worktree: Option<Value>,
}

impl CliWorkspaceRecord {
    fn to_cli_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_owned(), json!(self.id));
        obj.insert("name".to_owned(), json!(self.name));
        obj.insert("folderPath".to_owned(), json!(self.folder_path));
        obj.insert("permission".to_owned(), json!(self.access));
        obj.insert("access".to_owned(), json!(self.access));
        if self.scratch == Some(true) {
            obj.insert("scratch".to_owned(), json!(true));
        }
        obj.insert("createdAt".to_owned(), json!(self.created_at));
        obj.insert("updatedAt".to_owned(), json!(self.updated_at));
        if let Some(mem) = self.memory_enabled {
            obj.insert("memoryEnabled".to_owned(), json!(mem));
        }
        if let Some(ref wt) = self.managed_worktree {
            obj.insert("managedWorktree".to_owned(), wt.clone());
        }
        Value::Object(obj)
    }

    fn to_remote_object(&self) -> aiden_json::Object {
        let mut obj = aiden_json::Object::new();
        obj.insert("id", self.id.as_str().into());
        obj.insert("name", self.name.as_str().into());
        if !self.folder_path.is_empty() {
            obj.insert("folderPath", self.folder_path.as_str().into());
        }
        obj.insert("permission", self.access.as_str().into());
        if self.scratch == Some(true) {
            obj.insert("scratch", true.into());
        }
        obj.insert("createdAt", (self.created_at as f64).into());
        obj.insert("updatedAt", (self.updated_at as f64).into());
        if let Some(mem) = self.memory_enabled {
            obj.insert("memoryEnabled", mem.into());
        }
        if let Some(ref wt) = self.managed_worktree {
            obj.insert("managedWorktree", serde_to_aiden_json(wt));
        }
        obj
    }
}

fn workspace_file(agent_dir: &Path) -> PathBuf {
    agent_dir.join("workspaces.json")
}

fn load_workspaces(agent_dir: &Path) -> Result<Vec<CliWorkspaceRecord>, String> {
    let records: Vec<CliWorkspaceRecord> = read_json(&workspace_file(agent_dir))?.unwrap_or_default();
    for rec in &records {
        validate_access_tier(&rec.access)?;
    }
    Ok(records)
}

fn save_workspaces(agent_dir: &Path, workspaces: &[CliWorkspaceRecord]) -> Result<(), String> {
    for rec in workspaces {
        validate_access_tier(&rec.access)?;
    }
    atomic_json(&workspace_file(agent_dir), workspaces)
}

fn canonical_folder_matches(folder_path: &str) -> bool {
    if folder_path.is_empty() {
        return false;
    }
    let path = Path::new(folder_path);
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    fs::canonicalize(path).ok().is_some_and(|real| real.to_string_lossy() == folder_path)
}

fn scratch_directory_name(token: &str) -> String {
    const FIRST: &[&str] = &["amber", "cedar", "coral", "ember", "fern", "harbor", "linden", "meadow"];
    const SECOND: &[&str] = &["breeze", "canyon", "cove", "glade", "ridge", "river", "summit", "trail"];
    const THIRD: &[&str] = &["atelier", "bench", "desk", "folio", "loom", "notebook", "studio", "workshop"];
    let digest = Sha256::digest(format!("{token}:scratch").as_bytes());
    format!(
        "{}-{}-{}",
        FIRST[usize::from(digest[0]) % FIRST.len()],
        SECOND[usize::from(digest[1]) % SECOND.len()],
        THIRD[usize::from(digest[2]) % THIRD.len()],
    )
}

type WorkspaceCancelFn = Arc<dyn Fn(String) -> BoxFut<'static, ()> + Send + Sync>;

/// Live CLI workspace registry wired to generation cancellation and schedule revocation/restoration.
#[derive(Clone)]
struct CliWorkspaceRuntime {
    agent_dir: PathBuf,
    cancel_generation: WorkspaceCancelFn,
    cancel_schedules: WorkspaceCancelFn,
    resume_schedules: WorkspaceCancelFn,
    before_workspace_mutation: Option<WorkspaceMutationHook>,
}

impl CliWorkspaceRuntime {
    fn new(
        agent_dir: PathBuf,
        cancel_generation: WorkspaceCancelFn,
        cancel_schedules: WorkspaceCancelFn,
        resume_schedules: WorkspaceCancelFn,
        before_workspace_mutation: Option<WorkspaceMutationHook>,
    ) -> Self {
        Self { agent_dir, cancel_generation, cancel_schedules, resume_schedules, before_workspace_mutation }
    }

    fn offline(agent_dir: PathBuf) -> Self {
        let noop: WorkspaceCancelFn = Arc::new(|_| Box::pin(async {}));
        Self::new(agent_dir, Arc::clone(&noop), Arc::clone(&noop), noop, None)
    }

    fn list_records(&self) -> Result<Vec<CliWorkspaceRecord>, String> {
        load_workspaces(&self.agent_dir)
    }

    fn get_record(&self, id: &str) -> Result<Option<CliWorkspaceRecord>, String> {
        Ok(self.list_records()?.into_iter().find(|w| w.id == id))
    }

    fn effective_access_for_record(&self, record: &CliWorkspaceRecord) -> &'static str {
        match validate_access_tier(&record.access) {
            Ok("none") | Err(_) => "none",
            Ok(tier) => {
                if canonical_folder_matches(&record.folder_path) {
                    tier
                } else {
                    "none"
                }
            }
        }
    }

    fn create_from_folder_sync(
        &self,
        raw_folder: &str,
        name_override: Option<&str>,
    ) -> Result<CliWorkspaceRecord, String> {
        let resolved = if Path::new(raw_folder).is_absolute() {
            PathBuf::from(raw_folder)
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(raw_folder)
        };
        let canonical = fs::canonicalize(&resolved)
            .map_err(|e| format!("Workspace folder does not exist or cannot be resolved ({raw_folder}): {e}"))?;
        let meta = fs::metadata(&canonical)
            .map_err(|e| format!("Cannot inspect workspace folder {}: {e}", canonical.display()))?;
        if !meta.is_dir() {
            return Err(format!("Workspace path is not a directory: {}", canonical.display()));
        }
        let folder_path = canonical.to_string_lossy().into_owned();
        let name = name_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| canonical.file_name().and_then(|n| n.to_str()).unwrap_or("workspace").to_owned());
        let id = cli_workspace_id(&folder_path);
        let now_ms = SystemClock::new().now_ms();
        with_exclusive_file_lock(&workspace_file(&self.agent_dir), || {
            let mut list = load_workspaces(&self.agent_dir)?;
            if let Some(existing) = list.iter().find(|w| w.folder_path == folder_path || w.id == id) {
                return Ok(existing.clone());
            }
            let record = CliWorkspaceRecord {
                id,
                name,
                folder_path: folder_path.clone(),
                canonical_path: Some(folder_path),
                access: "ask".to_owned(),
                scratch: None,
                created_at: now_ms,
                updated_at: now_ms,
                memory_enabled: None,
                managed_worktree: None,
            };
            list.push(record.clone());
            save_workspaces(&self.agent_dir, &list)?;
            Ok(record)
        })
    }

    fn create_scratch_sync(&self) -> Result<CliWorkspaceRecord, String> {
        let scratch_root = self.agent_dir.join("scratch");
        ensure_private_dir_0700(&scratch_root)?;
        let token = uuid::Uuid::new_v4().to_string();
        let mut name = scratch_directory_name(&token);
        let mut folder = scratch_root.join(&name);
        if folder.exists() {
            name = format!("{name}-{}", &token[..6]);
            folder = scratch_root.join(&name);
        }
        ensure_private_dir_0700(&folder)?;
        let canonical = fs::canonicalize(&folder).unwrap_or(folder);
        let folder_path = canonical.to_string_lossy().into_owned();
        let now_ms = SystemClock::new().now_ms();
        with_exclusive_file_lock(&workspace_file(&self.agent_dir), || {
            let mut list = load_workspaces(&self.agent_dir)?;
            let record = CliWorkspaceRecord {
                id: format!("w-{}", uuid::Uuid::new_v4()),
                name,
                folder_path: folder_path.clone(),
                canonical_path: Some(folder_path),
                access: "ask".to_owned(),
                scratch: Some(true),
                created_at: now_ms,
                updated_at: now_ms,
                memory_enabled: None,
                managed_worktree: None,
            };
            list.push(record.clone());
            save_workspaces(&self.agent_dir, &list)?;
            Ok(record)
        })
    }

    async fn update_access(&self, target: &str, tier: &str) -> Result<CliWorkspaceRecord, String> {
        let valid_tier = validate_access_tier(tier).map_err(|_| "Expected access <id> <full|ask|none>.".to_owned())?;
        let existing = self.find_target(target)?.ok_or_else(|| "Workspace not found.".to_owned())?;
        if let Some(ref hook) = self.before_workspace_mutation {
            hook(existing.id.clone()).await;
        }
        let prev_access = existing.access.clone();
        let ws_id = existing.id.clone();
        let now_ms = SystemClock::new().now_ms();
        let updated = with_exclusive_file_lock(&workspace_file(&self.agent_dir), || {
            let mut list = load_workspaces(&self.agent_dir)?;
            let Some(ws) = list.iter_mut().find(|w| w.id == ws_id) else {
                return Err("Workspace not found.".to_owned());
            };
            ws.access = valid_tier.to_owned();
            ws.updated_at = now_ms;
            let cloned = ws.clone();
            save_workspaces(&self.agent_dir, &list)?;
            Ok(cloned)
        })?;
        // Revoking access (dropping from full, or entering none) cancels running work and schedules.
        if valid_tier == "none" || (prev_access == "full" && valid_tier != "full") {
            (self.cancel_generation)(ws_id.clone()).await;
            (self.cancel_schedules)(ws_id).await;
        } else if prev_access != "full" && valid_tier == "full" {
            (self.resume_schedules)(ws_id).await;
        }
        Ok(updated)
    }

    async fn remove_target(&self, target: &str) -> Result<CliWorkspaceRecord, String> {
        let existing = self.find_target(target)?.ok_or_else(|| "Workspace not found.".to_owned())?;
        let ws_id = existing.id.clone();
        (self.cancel_generation)(ws_id.clone()).await;
        (self.cancel_schedules)(ws_id.clone()).await;
        with_exclusive_file_lock(&workspace_file(&self.agent_dir), || {
            let mut list = load_workspaces(&self.agent_dir)?;
            let before = list.len();
            list.retain(|w| w.id != ws_id);
            if list.len() == before {
                return Err("Workspace not found.".to_owned());
            }
            save_workspaces(&self.agent_dir, &list)?;
            Ok(existing)
        })
    }

    fn find_target(&self, target: &str) -> Result<Option<CliWorkspaceRecord>, String> {
        let resolved = if Path::new(target).is_absolute() {
            PathBuf::from(target)
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(target)
        };
        let resolved_str = fs::canonicalize(&resolved).unwrap_or(resolved).to_string_lossy().into_owned();
        Ok(self.list_records()?.into_iter().find(|entry| entry.id == target || entry.folder_path == resolved_str))
    }

    /// Executes a `remote <subcommand>` control operation.
    pub async fn command(&self, args: &[String]) -> Result<Value, String> {
        const USAGE: &str = "Usage: workspace list | add <path> | remove <id> | access <id> <full|ask|none> | scratch";
        let action = args.first().map_or("list", String::as_str);
        match action {
            "list" => {
                if args.len() > 1 {
                    return Err(USAGE.to_owned());
                }
                let list: Vec<Value> = self.list_records()?.iter().map(CliWorkspaceRecord::to_cli_json).collect();
                Ok(Value::Array(list))
            }
            "scratch" => {
                if args.len() != 1 {
                    return Err(USAGE.to_owned());
                }
                Ok(self.create_scratch_sync()?.to_cli_json())
            }
            "add" => {
                if args.len() != 2 {
                    return Err(format!(
                        "Unexpected arguments for `workspace add` (use `aiden workspace access <id> <full|ask|none>` after adding). {USAGE}"
                    ));
                }
                let target = args[1].as_str();
                if target.is_empty() || target.starts_with('-') {
                    return Err(USAGE.to_owned());
                }
                Ok(self.create_from_folder_sync(target, None)?.to_cli_json())
            }
            "remove" => {
                if args.len() != 2 {
                    return Err(USAGE.to_owned());
                }
                let target = args[1].as_str();
                if target.is_empty() || target.starts_with('-') {
                    return Err(USAGE.to_owned());
                }
                Ok(self.remove_target(target).await?.to_cli_json())
            }
            "access" => {
                if args.len() != 3 {
                    return Err("Expected access <id> <full|ask|none>.".to_owned());
                }
                let target = args[1].as_str();
                let tier = args[2].as_str();
                if target.is_empty() || target.starts_with('-') {
                    return Err(USAGE.to_owned());
                }
                Ok(self.update_access(target, tier).await?.to_cli_json())
            }
            _ => Err(USAGE.to_owned()),
        }
    }
}

impl WorkspacesPort for CliWorkspaceRuntime {
    fn list(&self) -> HostResult<Vec<aiden_json::Value>> {
        let records = self.list_records().map_err(HostError::msg)?;
        Ok(records
            .iter()
            .map(|r| aiden_remote_host::workspaces::project_workspace(&r.to_remote_object(), ApprovalMode::Ask, None))
            .collect())
    }
}

impl WorkspaceApplicationPort for CliWorkspaceRuntime {
    fn list(&self) -> HostResult<Vec<aiden_json::Object>> {
        let records = self.list_records().map_err(HostError::msg)?;
        Ok(records.iter().map(CliWorkspaceRecord::to_remote_object).collect())
    }

    fn get(&self, workspace_id: &str) -> HostResult<Option<aiden_json::Object>> {
        let record = self.get_record(workspace_id).map_err(HostError::msg)?;
        Ok(record.map(|r| r.to_remote_object()))
    }

    fn create(&self, name: &str, permission: &str) -> BoxFut<'_, HostResult<aiden_json::Object>> {
        let name = name.to_owned();
        let permission = permission.to_owned();
        Box::pin(async move {
            let valid_tier = validate_access_tier(&permission).map_err(HostError::msg)?;
            let now_ms = SystemClock::new().now_ms();
            let record = with_exclusive_file_lock(&workspace_file(&self.agent_dir), || {
                let mut list = load_workspaces(&self.agent_dir)?;
                let rec = CliWorkspaceRecord {
                    id: format!("w-{}", uuid::Uuid::new_v4()),
                    name,
                    folder_path: String::new(),
                    canonical_path: None,
                    access: valid_tier.to_owned(),
                    scratch: None,
                    created_at: now_ms,
                    updated_at: now_ms,
                    memory_enabled: None,
                    managed_worktree: None,
                };
                list.push(rec.clone());
                save_workspaces(&self.agent_dir, &list)?;
                Ok(rec)
            })
            .map_err(HostError::msg)?;
            Ok(record.to_remote_object())
        })
    }

    fn create_scratch(&self) -> BoxFut<'_, HostResult<aiden_json::Object>> {
        Box::pin(async move {
            let rec = self.create_scratch_sync().map_err(HostError::msg)?;
            Ok(rec.to_remote_object())
        })
    }

    fn create_from_folder<'a>(
        &'a self,
        folder_path: &'a str,
        name: Option<&'a str>,
        assert_current: &'a (dyn Fn(&aiden_json::Object) -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<aiden_json::Object>> {
        Box::pin(async move {
            let canonical = fs::canonicalize(folder_path).map_err(|e| HostError::msg(e.to_string()))?;
            let meta = fs::metadata(&canonical).map_err(|e| HostError::msg(e.to_string()))?;
            let mut identity = aiden_json::Object::new();
            identity.insert("folderPath", canonical.to_string_lossy().as_ref().into());
            identity.insert("device", meta.dev().to_string().into());
            identity.insert("inode", meta.ino().to_string().into());
            assert_current(&identity)?;
            let rec = self.create_from_folder_sync(folder_path, name).map_err(HostError::msg)?;
            Ok(rec.to_remote_object())
        })
    }

    fn update(
        &self,
        workspace_id: &str,
        patch: &aiden_json::Object,
        assert_current: &(dyn Fn(&aiden_json::Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<aiden_json::Object> {
        let now_ms = SystemClock::new().now_ms();
        let (updated, prev_access, next_access) = with_exclusive_file_lock(&workspace_file(&self.agent_dir), || {
            let mut list = load_workspaces(&self.agent_dir)?;
            let Some(ws) = list.iter_mut().find(|w| w.id == workspace_id) else {
                return Err("Workspace not found.".to_owned());
            };
            let current_obj = ws.to_remote_object();
            if let Err(err) = assert_current(&current_obj) {
                return Err(err.to_string());
            }
            let prev_access = ws.access.clone();
            if let Some(name) = patch.get("name").and_then(aiden_json::Value::as_str) {
                ws.name = name.to_owned();
            }
            if let Some(perm) = patch.get("permission").and_then(aiden_json::Value::as_str) {
                let valid = validate_access_tier(perm)?;
                ws.access = valid.to_owned();
            }
            if let Some(mem) = patch.get("memoryEnabled").and_then(aiden_json::Value::as_bool) {
                ws.memory_enabled = Some(mem);
            }
            ws.updated_at = now_ms;
            let next_access = ws.access.clone();
            let cloned = ws.clone();
            save_workspaces(&self.agent_dir, &list)?;
            Ok((cloned, prev_access, next_access))
        })
        .map_err(HostError::msg)?;
        if next_access == "none" || (prev_access == "full" && next_access != "full") {
            let cancel_gen = Arc::clone(&self.cancel_generation);
            let cancel_sched = Arc::clone(&self.cancel_schedules);
            let ws_id = workspace_id.to_owned();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    cancel_gen(ws_id.clone()).await;
                    cancel_sched(ws_id).await;
                });
            }
        } else if prev_access != "full" && next_access == "full" {
            let resume_sched = Arc::clone(&self.resume_schedules);
            let ws_id = workspace_id.to_owned();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    resume_sched(ws_id).await;
                });
            }
        }
        Ok(updated.to_remote_object())
    }

    fn remove(
        &self,
        workspace_id: &str,
        assert_current: &(dyn Fn(&aiden_json::Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<()> {
        with_exclusive_file_lock(&workspace_file(&self.agent_dir), || {
            let mut list = load_workspaces(&self.agent_dir)?;
            let Some(ws) = list.iter().find(|w| w.id == workspace_id) else {
                return Err("Workspace not found.".to_owned());
            };
            if let Err(err) = assert_current(&ws.to_remote_object()) {
                return Err(err.to_string());
            }
            list.retain(|w| w.id != workspace_id);
            save_workspaces(&self.agent_dir, &list)?;
            Ok(())
        })
        .map_err(HostError::msg)?;
        let cancel_gen = Arc::clone(&self.cancel_generation);
        let cancel_sched = Arc::clone(&self.cancel_schedules);
        let ws_id = workspace_id.to_owned();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                cancel_gen(ws_id.clone()).await;
                cancel_sched(ws_id).await;
            });
        }
        Ok(())
    }
}

/// Offline-capable admin entry point for `aiden workspace …` (`workspaceCommand` in `workspaces.ts`).
pub async fn workspace_admin_command(agent_dir: &Path, args: &[String], env: &EnvSnapshot) -> Result<Value, String> {
    match remote_daemon_command(agent_dir, "workspace", args, env).await {
        Ok(val) => return Ok(val),
        Err(err) if matches!(err.code.as_deref(), Some("ENOENT" | "ECONNREFUSED")) => {}
        Err(err) => return Err(err.message),
    }
    let mut lease = acquire_lease(&agent_dir.join("serve"), false, None)?;
    let runtime = CliWorkspaceRuntime::offline(agent_dir.to_path_buf());
    let res = runtime.command(args).await;
    lease.release();
    res
}

// =================================================================================================
// Real CLI Scheduler (`packages/cli/src/schedules.ts`)
// =================================================================================================

struct CliScheduleEvents {
    stderr: OutputSink,
}

impl ScheduleServiceEvents for CliScheduleEvents {
    fn broadcast(&self, _payload: Value) {}

    fn warn(&self, message: &str) {
        (self.stderr)(&format!("{message}\n"));
    }

    fn error(&self, message: &str) {
        (self.stderr)(&format!("{message}\n"));
    }

    fn error_with(&self, message: &str, cause: &str) {
        (self.stderr)(&format!("{message} {cause}\n"));
    }
}

struct CliScheduleExecution {
    agent_dir: PathBuf,
    store: Arc<ScheduleStore>,
    active: Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
    bot_routine_executor: Mutex<Option<CliBotRoutineExecutorFn>>,
    mcp_manager: Mutex<Option<Arc<McpManager>>>,
    wall_deadline: Mutex<Option<Duration>>,
    env: EnvSnapshot,
}

impl Drop for CliScheduleExecution {
    fn drop(&mut self) {
        if let Some(mgr) = self.mcp_manager.lock().unwrap_or_else(PoisonError::into_inner).take() {
            std::thread::spawn(move || drop(mgr));
        }
    }
}

impl CliScheduleExecution {
    fn new(agent_dir: PathBuf, store: Arc<ScheduleStore>, env: EnvSnapshot) -> Self {
        Self {
            agent_dir,
            store,
            active: Mutex::new(HashMap::new()),
            bot_routine_executor: Mutex::new(None),
            mcp_manager: Mutex::new(None),
            wall_deadline: Mutex::new(None),
            env,
        }
    }

    fn shared_mcp_manager(&self) -> Arc<McpManager> {
        let mut guard = self.mcp_manager.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(guard.get_or_insert_with(|| shared_cli_mcp_manager(&self.agent_dir, &self.env)))
    }

    fn set_bot_routine_executor(&self, executor: CliBotRoutineExecutorFn) {
        *self.bot_routine_executor.lock().unwrap_or_else(PoisonError::into_inner) = Some(executor);
    }

    fn set_wall_deadline(&self, deadline: Duration) {
        *self.wall_deadline.lock().unwrap_or_else(PoisonError::into_inner) = Some(deadline);
    }

    fn disconnect_mcp(&self) {
        if let Some(mgr) = self.mcp_manager.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let ids: Vec<String> = mgr.configured_servers().into_iter().map(|s| s.id).collect();
            for id in ids {
                mgr.disconnect(&id);
            }
            drop(mgr);
        }
    }
}

impl ScheduleExecutionPort for CliScheduleExecution {
    fn run<'life0, 'async_trait>(
        &'life0 self,
        task: ScheduledTask,
        run_id: Option<String>,
        trigger: ScheduledRunTrigger,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledRun, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let started_at = SystemClock::new().now_ms();
            let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
            self.active.lock().unwrap_or_else(PoisonError::into_inner).insert(task.id.clone(), cancel_tx);

            // Durable Bot routines delegate to the attached Bot routine executor.
            if task.bot_id.is_some() {
                let bot_exec = self.bot_routine_executor.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let Some(exec) = bot_exec {
                    let cancel_tok = CancellationToken::new();
                    let cancel_tok_c = cancel_tok.clone();
                    let bridge = tokio::spawn(async move {
                        if *cancel_rx.borrow() {
                            cancel_tok_c.cancel();
                            return;
                        }
                        while cancel_rx.changed().await.is_ok() {
                            if *cancel_rx.borrow() {
                                cancel_tok_c.cancel();
                                break;
                            }
                        }
                    });
                    let by_hand = matches!(trigger, ScheduledRunTrigger::Manual { .. });
                    let res = exec(task.clone(), run_id, trigger, cancel_tok).await;
                    bridge.abort();
                    self.active.lock().unwrap_or_else(PoisonError::into_inner).remove(&task.id);
                    return match res {
                        Ok(record) => self.store.record_run(record).await,
                        Err(err) => {
                            let finished_at = SystemClock::new().now_ms();
                            self.store
                                .record_run(ScheduledRun {
                                    id: uuid::Uuid::new_v4().to_string(),
                                    task_id: task.id.clone(),
                                    started_at,
                                    finished_at,
                                    result: ScheduledRunResult::Error,
                                    output: String::new(),
                                    error: Some(err),
                                    chat_id: None,
                                    cancelled: None,
                                    skip_reason: None,
                                    by_hand: by_hand.then_some(true),
                                })
                                .await
                        }
                    };
                }
            }

            let mut output = String::new();
            let mut cancelled_run = false;
            let exec_result: Result<(), String> = async {
                let mcp_only_llm = task.mode == ScheduledTaskMode::Llm
                    && task.workspace_id.as_deref().is_none_or(str::is_empty)
                    && task.mcp_server_ids.as_ref().is_some_and(|ids| !ids.is_empty());
                let workspace = if mcp_only_llm {
                    None
                } else {
                    let workspaces = load_workspaces(&self.agent_dir)?;
                    let ws_id = task.workspace_id.as_deref().unwrap_or("");
                    let Some(workspace) = workspaces.into_iter().find(|w| w.id == ws_id) else {
                        return Err("Register and select a workspace before running a schedule.".to_owned());
                    };
                    if workspace.access != "full" {
                        return Err(UNATTENDED_FULL_ACCESS_REQUIRED.to_owned());
                    }
                    if !Path::new(&workspace.folder_path).is_dir() {
                        return Err(workspace_folder_missing_message(&workspace.name));
                    }
                    if !canonical_folder_matches(&workspace.folder_path) {
                        return Err(UNATTENDED_FULL_ACCESS_REQUIRED.to_owned());
                    }
                    Some(workspace)
                };
                match task.mode {
                    ScheduledTaskMode::Script => {
                        let Some(workspace) = workspace else {
                            return Err("Register and select a workspace before running a schedule.".to_owned());
                        };
                        if task.permission != ScheduledTaskPermission::Full {
                            return Err("Script schedules require explicit full permission.".to_owned());
                        }
                        let ws_path = PathBuf::from(&workspace.folder_path);
                        assert_scheduled_script_binding(
                            task.script_binding.as_ref(),
                            Some(Some(ws_path.as_path())),
                            task.script.as_deref(),
                        )?;
                        let mut env_map = BTreeMap::new();
                        for (k, v) in self.env.iter() {
                            env_map.insert(k.to_owned(), v.to_owned());
                        }
                        let res = run_bound_scheduled_script(
                            task.script_binding.as_ref(),
                            BoundScriptRunOptions {
                                cwd: ws_path,
                                timeout_ms: Some(300_000),
                                output_limit: None,
                                cancel: Some(cancel_rx),
                                group_probe: None,
                                env: env_map,
                            },
                            None::<fn() -> std::future::Ready<()>>,
                        )
                        .await?;
                        if res.aborted {
                            cancelled_run = true;
                            output = res.stdout;
                            return Err("Scheduled script was cancelled.".to_owned());
                        }
                        if res.exit_code != Some(0) || res.timed_out || res.output_limit_exceeded {
                            let detail = if res.stderr.trim().is_empty() {
                                "cancelled, timed out, or exceeded output budget"
                            } else {
                                res.stderr.trim()
                            };
                            return Err(format!("Scheduled script failed: {detail}"));
                        }
                        output = res.stdout;
                        Ok(())
                    }
                    ScheduledTaskMode::Llm => {
                        let provider_id = task.provider_id.as_deref().unwrap_or("").trim();
                        let model = task.model.as_deref().unwrap_or("").trim();
                        if provider_id.is_empty() || model.is_empty() {
                            return Err("Select an explicit provider and model for unattended inference.".to_owned());
                        }
                        let cancel_tok = CancellationToken::new();
                        let cancel_tok_c = cancel_tok.clone();
                        let bridge = tokio::spawn(async move {
                            if *cancel_rx.borrow() {
                                cancel_tok_c.cancel();
                                return;
                            }
                            while cancel_rx.changed().await.is_ok() {
                                if *cancel_rx.borrow() {
                                    cancel_tok_c.cancel();
                                    break;
                                }
                            }
                        });
                        let permission = if workspace.is_none() {
                            "none"
                        } else {
                            match task.permission {
                                ScheduledTaskPermission::Full => "full",
                                ScheduledTaskPermission::ReadOnly => "read-only",
                            }
                        };
                        let inference_task = ScheduledInferenceTask {
                            id: task.id.clone(),
                            prompt: task.prompt.clone().unwrap_or_default(),
                            provider_id: provider_id.to_owned(),
                            model: model.to_owned(),
                            permission: Some(permission.to_owned()),
                            web_search_enabled: task.web_search_enabled,
                            mcp_server_ids: task.mcp_server_ids.clone().unwrap_or_default(),
                        };
                        let wall_deadline = *self.wall_deadline.lock().unwrap_or_else(PoisonError::into_inner);
                        let shared_mcp = (!inference_task.mcp_server_ids.is_empty()).then(|| self.shared_mcp_manager());
                        let opts = ScheduledInferenceOptions { wall_deadline, shared_mcp };
                        let ws_path_buf = workspace.as_ref().map(|w| PathBuf::from(&w.folder_path));
                        let res = run_scheduled_inference_with_options(
                            &self.agent_dir,
                            ws_path_buf.as_deref(),
                            &inference_task,
                            &self.env,
                            cancel_tok,
                            opts,
                            || Ok(()),
                        )
                        .await;
                        bridge.abort();
                        output = res?;
                        Ok(())
                    }
                }
            }
            .await;

            self.active.lock().unwrap_or_else(PoisonError::into_inner).remove(&task.id);
            let finished_at = SystemClock::new().now_ms();
            let by_hand = matches!(trigger, ScheduledRunTrigger::Manual { .. });
            let run_id = run_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let record = match exec_result {
                Ok(()) => ScheduledRun {
                    id: run_id,
                    task_id: task.id.clone(),
                    started_at,
                    finished_at,
                    result: ScheduledRunResult::Success,
                    output,
                    error: None,
                    chat_id: None,
                    cancelled: None,
                    skip_reason: None,
                    by_hand: by_hand.then_some(true),
                },
                Err(err) if cancelled_run => ScheduledRun {
                    id: run_id,
                    task_id: task.id.clone(),
                    started_at,
                    finished_at,
                    result: ScheduledRunResult::Blocked,
                    output,
                    error: Some(err),
                    chat_id: None,
                    cancelled: Some(true),
                    skip_reason: None,
                    by_hand: by_hand.then_some(true),
                },
                Err(err) => ScheduledRun {
                    id: run_id,
                    task_id: task.id.clone(),
                    started_at,
                    finished_at,
                    result: ScheduledRunResult::Error,
                    output,
                    error: Some(err),
                    chat_id: None,
                    cancelled: None,
                    skip_reason: None,
                    by_hand: by_hand.then_some(true),
                },
            };
            self.store.record_run(record).await
        })
    }

    fn cancel(&self, task_id: &str) -> bool {
        if let Some(tx) = self.active.lock().unwrap_or_else(PoisonError::into_inner).get(task_id) {
            tx.send(true).ok();
            true
        } else {
            false
        }
    }

    fn cancel_all(&self) {
        for tx in self.active.lock().unwrap_or_else(PoisonError::into_inner).values() {
            tx.send(true).ok();
        }
    }

    fn runs_bot_routines(&self) -> bool {
        self.bot_routine_executor.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }
}

/// Unified CLI scheduler backed by `aiden-schedule`, `daemon_turns::run_scheduled_inference_with_options`,
/// and a shared per-daemon [`McpManager`] pool.
pub struct CliScheduler {
    agent_dir: PathBuf,
    /// Persistent schedule & run history store (`<agentDir>/schedules.json`).
    pub store: Arc<ScheduleStore>,
    execution: Arc<CliScheduleExecution>,
    /// Core scheduling service.
    pub service: Arc<ScheduleServiceCore>,
    ticker_cancel: CancellationToken,
    ticker_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    env: EnvSnapshot,
}

impl CliScheduler {
    /// Opens a standalone CLI scheduler rooted at `agent_dir` with default environment.
    pub fn open(agent_dir: PathBuf) -> Arc<Self> {
        Self::new(agent_dir, Arc::new(|_| {}), EnvSnapshot::default())
    }

    fn new(agent_dir: PathBuf, stderr: OutputSink, env: EnvSnapshot) -> Arc<Self> {
        let store = Arc::new(ScheduleStore::open(&agent_dir));
        let execution = Arc::new(CliScheduleExecution::new(agent_dir.clone(), Arc::clone(&store), env.clone()));
        let events = Arc::new(CliScheduleEvents { stderr });
        let service = Arc::new(ScheduleServiceCore::new(
            Arc::clone(&store),
            Arc::clone(&execution) as Arc<dyn ScheduleExecutionPort>,
            events,
        ));
        let verifier_dir = agent_dir.clone();
        service.set_script_verifier(Some(Arc::new(move |task: &ScheduledTask| {
            let workspaces = load_workspaces(&verifier_dir)?;
            let folder = task
                .workspace_id
                .as_deref()
                .and_then(|id| workspaces.iter().find(|w| w.id == id))
                .map(|w| PathBuf::from(&w.folder_path));
            let expected = scheduled_task_script_name(task);
            assert_scheduled_script_binding(task.script_binding.as_ref(), Some(folder.as_deref()), expected)
        })));
        Arc::new(Self {
            agent_dir,
            store,
            execution,
            service,
            ticker_cancel: CancellationToken::new(),
            ticker_handle: Mutex::new(None),
            env,
        })
    }

    /// Attaches the Bot routine executor used when a scheduled task targets a `bot_id`.
    pub fn set_bot_routine_executor(&self, executor: CliBotRoutineExecutorFn) {
        self.execution.set_bot_routine_executor(executor);
    }

    /// Overrides the 6-hour wall-clock deadline for scheduled inference turns (used by tests).
    pub fn set_wall_deadline_for_test(&self, deadline: Duration) {
        self.execution.set_wall_deadline(deadline);
    }

    /// Saves a scheduled task after enforcing CLI script binding and explicit-model guards.
    pub async fn save(&self, input: ScheduledTaskInput, bind_from_disk: bool) -> Result<ScheduledTask, String> {
        self.save_input(input, bind_from_disk).await
    }

    /// Runs `task_id` immediately, recording the run result in [`Self::store`].
    pub async fn run_now(&self, task_id: &str, run_id: Option<&str>) -> Result<ScheduledRun, String> {
        self.service
            .run_now(
                task_id,
                ServiceMutationOptions { run_id: run_id.map(str::to_owned), ..ServiceMutationOptions::default() },
            )
            .await
    }

    /// Cancels an active scheduled run for `task_id`, returning whether one was active.
    pub fn cancel_running(&self, task_id: &str) -> bool {
        self.execution.cancel(task_id)
    }

    /// Starts the scheduler ticker and immediately fires any jobs already due.
    pub async fn start(&self) -> Result<(), String> {
        let enabled = read_json::<Value>(&self.agent_dir.join("aiden.json"))
            .ok()
            .flatten()
            .and_then(|v| v.get("scheduledTasksEnabled").and_then(Value::as_bool))
            .unwrap_or(true);
        self.service.start_with_settings(async move { Ok(enabled) }).await?;
        let now = SystemClock::new().now_ms();
        let _ = self.service.fire_due_jobs(now);
        let _ = self.service.pump_catch_up(now);
        let cancel = self.ticker_cancel.clone();
        let svc = Arc::clone(&self.service);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = cancel.cancelled() => break,
                    () = sleep(Duration::from_secs(1)) => {
                        let now = SystemClock::new().now_ms();
                        let _ = svc.fire_due_jobs(now);
                        let _ = svc.pump_catch_up(now);
                    }
                }
            }
        });
        *self.ticker_handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
        Ok(())
    }

    /// Stops the scheduler ticker, settles in-flight runs, and disconnects pooled MCP children.
    pub async fn stop_and_settle(&self) {
        self.ticker_cancel.cancel();
        let handle = self.ticker_handle.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(h) = handle {
            drop(h.await);
        }
        self.service.stop_and_settle().await;
        let exec = Arc::clone(&self.execution);
        drop(tokio::task::spawn_blocking(move || exec.disconnect_mcp()).await);
    }

    async fn save_input(&self, mut input: ScheduledTaskInput, bind_from_disk: bool) -> Result<ScheduledTask, String> {
        if input.trigger.is_some() {
            return Err(
                "Tasks that run when something changes, from a link or from a connected app run in the desktop app only."
                    .to_owned(),
            );
        }
        if input.bot_id.is_some() {
            return self.service.save(input, ServiceMutationOptions::default()).await;
        }
        if input.mode == Some(ScheduledTaskMode::Script) {
            if input.permission != Some(aiden_schedule::types::ScheduledTaskPermission::Full) {
                return Err("Script schedules require explicit full permission.".to_owned());
            }
            let workspaces = load_workspaces(&self.agent_dir)?;
            let ws_id = input.workspace_id.as_deref().unwrap_or("");
            let Some(workspace) = workspaces.into_iter().find(|w| w.id == ws_id) else {
                return Err("Script tasks require a registered workspace with Full access.".to_owned());
            };
            if workspace.access != "full" || !canonical_folder_matches(&workspace.folder_path) {
                return Err("Script tasks require a registered workspace with Full access.".to_owned());
            }
            let ws_path = PathBuf::from(&workspace.folder_path);
            if bind_from_disk {
                let home = aiden_profile::home_dir(&self.env);
                input.script_binding = Some(bind_scheduled_script(&ScriptLookupInput {
                    script: input.script.clone().unwrap_or_default(),
                    workspace_root: Some(ws_path),
                    home_directory: home,
                })?);
            } else {
                assert_scheduled_script_binding(
                    input.script_binding.as_ref(),
                    Some(Some(ws_path.as_path())),
                    input.script.as_deref(),
                )?;
            }
        }
        if input.mode == Some(ScheduledTaskMode::Llm) {
            let has_explicit = input.provider_id.as_deref().is_some_and(|s| !s.is_empty())
                && input.model.as_deref().is_some_and(|s| !s.is_empty());
            if !has_explicit {
                input.provider_fingerprint = None;
                if input.enabled != Some(false) {
                    return Err("Enabled LLM schedules require an explicit provider and model.".to_owned());
                }
            } else if input.provider_fingerprint.is_none() {
                let p = input.provider_id.as_deref().unwrap_or("");
                let m = input.model.as_deref().unwrap_or("");
                let digest = Sha256::digest(format!("{p}:{m}").as_bytes());
                input.provider_fingerprint = Some(digest.iter().map(|b| format!("{b:02x}")).collect());
            }
        }
        self.service.save(input, ServiceMutationOptions::default()).await
    }

    /// Executes a `remote <subcommand>` control operation.
    pub async fn command(&self, args: &[String]) -> Result<Value, String> {
        let action = args.first().map_or("list", String::as_str);
        let value = args.get(1).map(String::as_str);
        let timezone = args.get(2).map(String::as_str);
        let max_args = match action {
            "preview" => 3,
            "list" | "status" => 1,
            _ => 2,
        };
        if args.len() > max_args {
            return Err(SCHEDULE_USAGE.to_owned());
        }
        match action {
            "list" => {
                let tasks = if self.agent_dir.join("schedules.json").exists() {
                    ScheduleStore::open(&self.agent_dir).list().await
                } else {
                    self.store.list().await
                };
                serde_json::to_value(tasks).map_err(|e| e.to_string())
            }
            "status" => {
                let now = SystemClock::new().now_ms();
                let tasks: Vec<ScheduledTask> = self
                    .store
                    .list()
                    .await
                    .into_iter()
                    .filter(|t| t.enabled || t.pending_routine_fires.as_ref().is_some_and(|f| !f.is_empty()))
                    .collect();
                let next_run_at = tasks.iter().filter(|t| t.enabled).filter_map(|t| t.next_run_at).min();
                let overdue_ids: Vec<String> = tasks
                    .iter()
                    .filter(|t| t.enabled && t.next_run_at.is_some_and(|n| n < now - 15 * 60_000))
                    .map(|t| t.id.clone())
                    .collect();
                let pending_routine_fires: usize =
                    tasks.iter().map(|t| t.pending_routine_fires.as_ref().map_or(0, Vec::len)).sum();
                Ok(json!({
                    "checkedAt": now,
                    "nextRunAt": next_run_at,
                    "overdueTaskIds": overdue_ids,
                    "pendingRoutineFires": pending_routine_fires,
                }))
            }
            "runs" => {
                let Some(id) = value.filter(|s| !s.is_empty()) else {
                    return Err("Provide a task id.".to_owned());
                };
                let runs = self.store.runs(id, 50).await;
                serde_json::to_value(runs).map_err(|e| e.to_string())
            }
            "notifications" => {
                let since = match value {
                    None => None,
                    Some(raw) => {
                        let valid_cursor = Regex::new(r"^(?:0|[1-9]\d{0,15})$").is_ok_and(|re| re.is_match(raw));
                        let parsed = raw.parse::<i64>().ok();
                        if !valid_cursor || parsed.is_none() {
                            return Err("Provide an epoch-milliseconds cursor.".to_owned());
                        }
                        parsed
                    }
                };
                let tasks = self.store.list().await;
                let mut items: Vec<(String, Value)> = Vec::new();
                for task in tasks {
                    let task_name: String = task.name.chars().take(120).collect();
                    let runs = self.store.runs(&task.id, 50).await;
                    for run in runs {
                        if since.is_some_and(|s| run.finished_at < s)
                            || run.result == ScheduledRunResult::Silent
                            || run.finished_at < run.started_at
                        {
                            continue;
                        }
                        let failed = matches!(run.result, ScheduledRunResult::Error | ScheduledRunResult::Blocked);
                        let summary_src = run.error.as_deref().or(if run.output.is_empty() {
                            None
                        } else {
                            Some(run.output.as_str())
                        });
                        let finished_iso = format_rfc3339_ms(run.finished_at);
                        let mut row = Map::new();
                        row.insert("id".to_owned(), json!(run.id));
                        row.insert("taskId".to_owned(), json!(task.id));
                        row.insert("taskName".to_owned(), json!(task_name));
                        row.insert("status".to_owned(), json!(if failed { "failed" } else { "succeeded" }));
                        row.insert("startedAt".to_owned(), json!(format_rfc3339_ms(run.started_at)));
                        row.insert("finishedAt".to_owned(), json!(finished_iso));
                        row.insert("notify".to_owned(), json!(task.notify));
                        if let Some(src) = summary_src {
                            let truncated: String = src.chars().take(2_000).collect();
                            if !truncated.is_empty() {
                                row.insert("summary".to_owned(), json!(truncated));
                            }
                        }
                        if failed {
                            let code =
                                if run.result == ScheduledRunResult::Blocked { "blocked" } else { "execution_failed" };
                            row.insert("errorCode".to_owned(), json!(code));
                        }
                        items.push((finished_iso, Value::Object(row)));
                    }
                }
                items.sort_by(|a, b| a.0.cmp(&b.0));
                let mut kept: Vec<Value> = items.into_iter().take(100).map(|(_, v)| v).collect();
                kept.reverse();
                Ok(json!({ "notifications": kept, "now": SystemClock::new().now_ms() }))
            }
            "preview" => {
                let Some(expr) = value.filter(|s| !s.is_empty()) else {
                    return Err("Provide a quoted cron expression.".to_owned());
                };
                let tz = timezone.map(str::to_owned).unwrap_or_else(system_timezone);
                let runs = next_scheduled_runs(expr, &tz, 5, SystemClock::new().now_ms())?;
                serde_json::to_value(runs).map_err(|e| e.to_string())
            }
            "save" => {
                let mut input: ScheduledTaskInput =
                    require_json_file(value, "Provide a JSON file containing ScheduledTaskInput.")?;
                input.script_binding = None;
                let saved = self.save_input(input, true).await?;
                serde_json::to_value(saved).map_err(|e| e.to_string())
            }
            "remove" => {
                let Some(id) = value.filter(|s| !s.is_empty()) else {
                    return Err(SCHEDULE_USAGE.to_owned());
                };
                self.service.remove(id, ServiceMutationOptions::default()).await?;
                Ok(json!({ "removed": id }))
            }
            "pause" => {
                let Some(id) = value.filter(|s| !s.is_empty()) else {
                    return Err(SCHEDULE_USAGE.to_owned());
                };
                let paused = self.service.pause(id, ServiceMutationOptions::default()).await?;
                serde_json::to_value(paused).map_err(|e| e.to_string())
            }
            "resume" => {
                let Some(id) = value.filter(|s| !s.is_empty()) else {
                    return Err(SCHEDULE_USAGE.to_owned());
                };
                let resumed = self.service.resume(id, ServiceMutationOptions::default()).await?;
                serde_json::to_value(resumed).map_err(|e| e.to_string())
            }
            "run" => {
                let Some(id) = value.filter(|s| !s.is_empty()) else {
                    return Err(SCHEDULE_USAGE.to_owned());
                };
                let run = self.service.run_now(id, ServiceMutationOptions::default()).await?;
                serde_json::to_value(run).map_err(|e| e.to_string())
            }
            _ => Err(SCHEDULE_USAGE.to_owned()),
        }
    }
}

/// Offline-capable admin entry point for `aiden schedule …` (`scheduleCommand` in `schedules.ts`).
pub async fn schedule_admin_command(agent_dir: &Path, args: &[String], env: &EnvSnapshot) -> Result<Value, String> {
    match remote_daemon_command(agent_dir, "schedule", args, env).await {
        Ok(val) => return Ok(val),
        Err(err) if matches!(err.code.as_deref(), Some("ENOENT" | "ECONNREFUSED")) => {}
        Err(err) => return Err(err.message),
    }
    let mut lease = acquire_lease(&agent_dir.join("serve"), false, None)?;
    let stderr: OutputSink = Arc::new(|text| {
        eprint!("{text}");
    });
    let scheduler = CliScheduler::new(agent_dir.to_path_buf(), stderr, env.clone());
    let res = scheduler.command(args).await;
    scheduler.stop_and_settle().await;
    lease.release();
    res
}

// =================================================================================================
// Real CLI Telegram bridge (`packages/cli/src/telegram.ts`)
// =================================================================================================

struct CliTelegramConfig {
    agent_dir: PathBuf,
    settings_path: PathBuf,
    runtime_path: PathBuf,
    token_env: Option<String>,
}

impl CliTelegramConfig {
    fn read_settings(&self) -> Result<TelegramAppSettings, String> {
        Ok(read_json::<TelegramAppSettings>(&self.settings_path)?.unwrap_or_default())
    }

    async fn resolve_token(&self) -> Option<String> {
        if let Some(tok) = self.token_env.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(tok.to_owned());
        }
        InsightCredentials::new(&self.agent_dir).read("telegram").await.ok().flatten()
    }

    fn read_offset(&self) -> Result<Option<i64>, String> {
        Ok(read_json::<Value>(&self.runtime_path)?.and_then(|v| v.get("lastUpdateId").and_then(Value::as_i64)))
    }
}

impl TelegramServiceConfig for CliTelegramConfig {
    fn snapshot<'life0, 'async_trait>(
        &'life0 self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<TelegramConfigSnapshot, String>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let settings = self.read_settings()?;
            let has_token = self.resolve_token().await.is_some();
            let allowed_user_id = settings.telegram_allowed_user_id;
            let enabled = settings.telegram_enabled == Some(true) && allowed_user_id.is_some_and(|id| id > 0);
            Ok(TelegramConfigSnapshot { enabled, has_token, allowed_user_id, last_update_id: self.read_offset()? })
        })
    }

    fn get_offset<'life0, 'async_trait>(
        &'life0 self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<i64>, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.read_offset() })
    }

    fn persist_offset<'life0, 'async_trait>(
        &'life0 self,
        update_id: i64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let current = self.read_offset()?.unwrap_or(-1);
            let next = current.max(update_id);
            atomic_json(&self.runtime_path, &json!({ "lastUpdateId": next }))
        })
    }

    fn clear_offset<'life0, 'async_trait>(
        &'life0 self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { atomic_json(&self.runtime_path, &json!({})) })
    }

    fn get_settings<'life0, 'async_trait>(
        &'life0 self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<TelegramAppSettings, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.read_settings() })
    }

    fn set_settings<'life0, 'async_trait>(
        &'life0 self,
        patch: TelegramSettingsPatch,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<TelegramAppSettings, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let mut current = self.read_settings()?;
            if let Some(enabled) = patch.telegram_enabled {
                current.telegram_enabled = Some(enabled);
            }
            if let aiden_telegram::types::PatchField::Set(user_id) = patch.telegram_allowed_user_id {
                current.telegram_allowed_user_id = user_id;
            }
            if let aiden_telegram::types::PatchField::Set(ws_id) = patch.telegram_workspace_id {
                current.telegram_workspace_id = ws_id;
            }
            if let aiden_telegram::types::PatchField::Set(provider_id) = patch.telegram_provider_id {
                current.telegram_provider_id = provider_id;
            }
            if let aiden_telegram::types::PatchField::Set(model) = patch.telegram_model {
                current.telegram_model = model;
            }
            if let aiden_telegram::types::PatchField::Set(level) = patch.telegram_thinking_level {
                current.telegram_thinking_level = level;
            }
            atomic_json(&self.settings_path, &current)?;
            Ok(current)
        })
    }
}

struct DaemonTelegramTurnLease(DaemonTurnLease);

impl ChatTurnLease for DaemonTelegramTurnLease {
    fn release(&self) {
        self.0.release();
    }

    fn settle_async_work(&self) {
        self.0.settle_async_work();
    }
}

struct CliTelegramLlm {
    chats: Arc<DaemonChats>,
}

impl TelegramLlmClient for CliTelegramLlm {
    fn begin_chat_turn(
        &self,
        chat_id: &str,
        turn_id: &str,
        owner_id: &str,
    ) -> Option<Box<dyn aiden_telegram::telegram_turn::ChatTurnLease>> {
        self.chats
            .begin_chat_turn(chat_id, turn_id, owner_id)
            .map(|lease| Box::new(DaemonTelegramTurnLease(lease)) as Box<dyn ChatTurnLease>)
    }

    fn start<'life0, 'life1, 'async_trait>(
        &'life0 self,
        stream_id: &'life1 str,
        params: TelegramLlmStartParams,
        owner: TelegramBackgroundOwner,
        options: TelegramLlmStartOptions,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let stream_id = stream_id.to_owned();
        Box::pin(async move {
            let tg_owner = Arc::new(owner);
            let stream_for_sink = stream_id.clone();
            let tg_for_sink = Arc::clone(&tg_owner);
            let daemon_owner = DaemonTurnOwnerClient::with_kind(tg_owner.document_id(), "telegram").with_event_sink(
                Arc::new(move |channel: &str, payload: &aiden_json::Value| {
                    let event = match channel {
                        "chat:delta" => {
                            let delta = payload
                                .get("delta")
                                .or_else(|| payload.get("text"))
                                .and_then(aiden_json::Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            TelegramOwnerEvent::Delta(delta)
                        }
                        "chat:done" => {
                            let content =
                                payload.get("content").and_then(aiden_json::Value::as_str).unwrap_or("").to_owned();
                            TelegramOwnerEvent::Done { stream_id: stream_for_sink.clone(), content }
                        }
                        "chat:error" => {
                            let message = payload
                                .get("message")
                                .and_then(aiden_json::Value::as_str)
                                .unwrap_or("Telegram turn failed.")
                                .to_owned();
                            let content =
                                payload.get("content").and_then(aiden_json::Value::as_str).unwrap_or("").to_owned();
                            TelegramOwnerEvent::Error {
                                stream_id: stream_for_sink.clone(),
                                message,
                                content: Some(content),
                            }
                        }
                        other => TelegramOwnerEvent::Other {
                            channel: other.to_owned(),
                            payload: aiden_json_to_serde(payload),
                        },
                    };
                    drop(tg_for_sink.send(event));
                }),
            );
            let usage_source =
                if options.usage_source.trim().is_empty() { "telegram".to_owned() } else { options.usage_source };
            let start_params = DaemonTurnStartParams {
                chat_id: params.chat_id,
                workspace_id: params.workspace_id.unwrap_or_default(),
                provider_id: params.provider_id,
                model: params.model,
                text: params.user_content,
                usage_source,
                bot_audience_id: None,
            };
            self.chats.start(&stream_id, start_params, daemon_owner).await
        })
    }

    fn is_chat_busy(&self, chat_id: &str) -> bool {
        self.chats.is_chat_busy(chat_id)
    }

    fn wait_for_chat_idle<'life0, 'life1, 'async_trait>(
        &'life0 self,
        chat_id: &'life1 str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.chats.wait_for_chat_idle(chat_id).await })
    }

    fn cancel_chat<'life0, 'life1, 'async_trait>(
        &'life0 self,
        chat_id: &'life1 str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { self.chats.cancel_chat(chat_id, "user_stop").await })
    }
}

struct CliTelegramChatStore {
    chat_store: Arc<ChatStore>,
}

impl CliTelegramChatStore {
    fn project(obj: &aiden_json::Object) -> TelegramChatRecord {
        TelegramChatRecord {
            id: obj.get("id").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned(),
            workspace_id: obj.get("workspaceId").and_then(aiden_json::Value::as_str).map(str::to_owned),
            bot_id: obj.get("botId").and_then(aiden_json::Value::as_str).map(str::to_owned),
            provider_id: obj.get("providerId").and_then(aiden_json::Value::as_str).map(str::to_owned),
            model: obj.get("model").and_then(aiden_json::Value::as_str).map(str::to_owned),
            title: obj.get("title").and_then(aiden_json::Value::as_str).unwrap_or("New Chat").to_owned(),
            updated_at: obj.get("updatedAt").and_then(aiden_json::Value::as_i64).unwrap_or(0),
        }
    }
}

impl TelegramChatStore for CliTelegramChatStore {
    fn create<'life0, 'async_trait>(
        &'life0 self,
        input: CreateTelegramChatInput,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<TelegramChatRecord, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let created = self
                .chat_store
                .create(aiden_chats::store::NewChat {
                    id: Some(input.id),
                    title: Some(input.title),
                    workspace_id: input.workspace_id,
                    bot_id: input.bot_id,
                    provider_id: input.provider_id,
                    model: input.model,
                    ..Default::default()
                })
                .map_err(|e| e.to_string())?;
            Ok(Self::project(&created))
        })
    }

    fn get<'life0, 'life1, 'async_trait>(
        &'life0 self,
        id: &'life1 str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<TelegramChatRecord>, String>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let chat = self.chat_store.get(id).map_err(|e| e.to_string())?;
            Ok(chat.as_ref().map(Self::project))
        })
    }

    fn append_message<'life0, 'life1, 'life2, 'life3, 'life4, 'life5, 'life6, 'async_trait>(
        &'life0 self,
        id: &'life1 str,
        role: &'life2 str,
        content: &'life3 str,
        _attachments: &'life4 [TelegramAttachment],
        provider_id: Option<&'life5 str>,
        model: Option<&'life6 str>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<TelegramChatRecord, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        'life3: 'async_trait,
        'life4: 'async_trait,
        'life5: 'async_trait,
        'life6: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let msg = aiden_json::json!({
                "id": uuid::Uuid::new_v4().to_string(),
                "role": role,
                "content": content,
                "timestamp": SystemClock::new().now_ms(),
            });
            let updated = self
                .chat_store
                .append_message(
                    id,
                    &msg,
                    aiden_chats::store::AppendMeta {
                        provider_id: provider_id.map(str::to_owned),
                        model: model.map(str::to_owned),
                        auto_title: true,
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;
            Ok(Self::project(&updated))
        })
    }
}

struct CliTelegramTurnDeps {
    agent_dir: PathBuf,
    settings_path: PathBuf,
    env: EnvSnapshot,
    llm: CliTelegramLlm,
    store: CliTelegramChatStore,
    workspaces: CliWorkspaceRuntime,
}

impl TelegramTurnDeps for CliTelegramTurnDeps {
    fn llm_client(&self) -> &dyn TelegramLlmClient {
        &self.llm
    }

    fn chat_store(&self) -> &dyn TelegramChatStore {
        &self.store
    }

    fn resolve_provider<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        provider_id: Option<&'life1 str>,
        model: Option<&'life2 str>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<ResolvedTelegramProvider>, String>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        let explicit_pid = provider_id.map(str::to_owned);
        let explicit_model = model.map(str::to_owned);
        Box::pin(async move {
            let saved = read_json::<TelegramAppSettings>(&self.settings_path)?.unwrap_or_default();
            let pid = explicit_pid.or(saved.telegram_provider_id).filter(|s| !s.trim().is_empty());
            let mid = explicit_model.or(saved.telegram_model).filter(|s| !s.trim().is_empty());
            let (Some(provider_id), Some(model_id)) = (pid, mid) else {
                return Ok(None);
            };
            let runtime = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone())?;
            let Some((selected, _)) = runtime.get_model(&provider_id, &model_id) else {
                return Ok(None);
            };
            let kind = if selected.api == "anthropic-messages" {
                "anthropic"
            } else if selected.api == "google-generative-ai" {
                "google"
            } else {
                "openai"
            };
            Ok(Some(ResolvedTelegramProvider {
                provider_id: provider_id.clone(),
                model: model_id,
                provider: TelegramStoredProviderRef {
                    id: provider_id.clone(),
                    kind: kind.to_owned(),
                    label: provider_id,
                    base_url: (!selected.base_url.is_empty()).then_some(selected.base_url),
                    needs_key: true,
                    deployment: None,
                    is_builtin: Some(true),
                },
            }))
        })
    }

    fn broadcast_metadata(&self, _chat: &TelegramChatRecord) {}

    fn resolve_workspace<'life0, 'life1, 'async_trait>(
        &'life0 self,
        workspace_id: Option<&'life1 str>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<TelegramWorkspaceResolution, String>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let Some(id) = workspace_id else {
                return Ok(TelegramWorkspaceResolution::Stale);
            };
            let record = self.workspaces.get_record(id)?;
            match record {
                Some(rec) if self.workspaces.effective_access_for_record(&rec) == "full" => {
                    Ok(TelegramWorkspaceResolution::Project { workspace_id: rec.id })
                }
                _ => Ok(TelegramWorkspaceResolution::Stale),
            }
        })
    }
}

struct CliTelegramHost {
    api: TelegramBotApi,
    config: CliTelegramConfig,
    turn_deps: CliTelegramTurnDeps,
    workspaces: CliWorkspaceRuntime,
    chats: Arc<DaemonChats>,
    ownership: TelegramOwnershipLease,
    stderr: OutputSink,
}

impl TelegramServiceHost for CliTelegramHost {
    fn api(&self) -> &TelegramBotApi {
        &self.api
    }

    fn config(&self) -> &dyn TelegramServiceConfig {
        &self.config
    }

    fn turn_deps(&self) -> &dyn TelegramTurnDeps {
        &self.turn_deps
    }

    fn now(&self) -> i64 {
        SystemClock::new().now_ms()
    }

    fn warn(&self, message: &str) {
        (self.stderr)(&format!("aiden: {message}\n"));
    }

    fn error(&self, message: &str, cause: Option<&str>) {
        match cause {
            Some(c) if !c.is_empty() => (self.stderr)(&format!("aiden: {message}: {c}\n")),
            _ => (self.stderr)(&format!("aiden: {message}\n")),
        }
    }

    fn list_workspaces<'life0, 'async_trait>(
        &'life0 self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Vec<TelegramWorkspaceChoice>, String>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let list = self.workspaces.list_records()?;
            Ok(list
                .into_iter()
                .filter(|item| self.workspaces.effective_access_for_record(item) == "full")
                .map(|item| TelegramWorkspaceChoice { id: item.id, name: item.name, folder_path: item.folder_path })
                .collect())
        })
    }

    fn can_abort_chat(&self) -> bool {
        true
    }

    fn abort_chat<'life0, 'life1, 'async_trait>(
        &'life0 self,
        chat_id: &'life1 str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.chats.cancel_chat(chat_id, "user_stop").await;
            Ok(())
        })
    }

    fn acquire_ownership(&self) -> Result<OwnershipAcquireResult, String> {
        self.ownership.acquire().map_err(|e| e.to_string())
    }

    fn release_ownership(&self) {
        self.ownership.release();
    }
}

struct CliTelegram {
    core: TelegramServiceCore,
}

impl CliTelegram {
    fn new(
        agent_dir: &Path,
        workspaces: CliWorkspaceRuntime,
        chats: Arc<DaemonChats>,
        stderr: OutputSink,
        env: &EnvSnapshot,
    ) -> Self {
        let token = env.get("AIDEN_TELEGRAM_TOKEN").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let token_for_transport = token.clone();
        let cred_dir_for_transport = agent_dir.to_path_buf();
        let resolver: TokenResolver = Arc::new(move || {
            let tok = token_for_transport.clone();
            let dir = cred_dir_for_transport.clone();
            Box::pin(async move {
                if let Some(t) = tok {
                    return Some(t);
                }
                InsightCredentials::new(&dir).read("telegram").await.ok().flatten()
            })
        });
        let mut transport = HttpTelegramTransport::new(resolver);
        if let Some(base) = env.get("AIDEN_TELEGRAM_API_BASE").map(str::trim).filter(|s| !s.is_empty()) {
            transport = transport.with_base_url(base.to_owned());
        }
        let api = TelegramBotApi::new(Arc::new(transport), None, None);
        let settings_path = agent_dir.join("telegram.json");
        let config = CliTelegramConfig {
            agent_dir: agent_dir.to_path_buf(),
            settings_path: settings_path.clone(),
            runtime_path: agent_dir.join("telegram-runtime.json"),
            token_env: token,
        };
        let turn_deps = CliTelegramTurnDeps {
            agent_dir: agent_dir.to_path_buf(),
            settings_path,
            env: env.clone(),
            llm: CliTelegramLlm { chats: Arc::clone(&chats) },
            store: CliTelegramChatStore { chat_store: Arc::clone(&chats.chat_store) },
            workspaces: workspaces.clone(),
        };
        let ownership = TelegramOwnershipLease::new(TelegramOwnershipOptions::new(agent_dir.to_path_buf(), "default"));
        let host = Arc::new(CliTelegramHost { api, config, turn_deps, workspaces, chats, ownership, stderr });
        Self { core: TelegramServiceCore::new(host) }
    }

    async fn start(&self) -> Result<(), String> {
        self.core.start().await
    }

    async fn stop_and_settle(&self) {
        let _ = self.core.stop_and_settle().await;
    }
}

// =================================================================================================
// Real CLI Bots (`aiden-bots` + `aiden-bot-runtime`, `packages/cli/src/bots.ts`)
// =================================================================================================

struct CliBotRollbackAnchor {
    path: PathBuf,
}

impl CliBotRollbackAnchor {
    fn new(agent_dir: &Path) -> Self {
        Self { path: agent_dir.join("authority").join("bot-anchor.json") }
    }

    fn read_unlocked(&self) -> Result<Option<String>, BotCapabilityUnavailableError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(BotCapabilityUnavailableError::new()),
        };
        let parsed: Value = serde_json::from_str(&text).map_err(|_| BotCapabilityUnavailableError::new())?;
        match parsed.get("value") {
            Some(Value::Null) | None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            _ => Err(BotCapabilityUnavailableError::new()),
        }
    }
}

impl BotCapabilityRollbackAnchor for CliBotRollbackAnchor {
    fn load(&self) -> Result<Option<String>, BotCapabilityUnavailableError> {
        with_exclusive_file_lock(&self.path, || self.read_unlocked().map_err(|e| e.to_string()))
            .map_err(|_| BotCapabilityUnavailableError::new())
    }

    fn store(&self, value: &str, expected: Option<&str>) -> Result<(), BotCapabilityUnavailableError> {
        with_exclusive_file_lock(&self.path, || {
            let current = self.read_unlocked().map_err(|e| e.to_string())?;
            if current.as_deref() != expected {
                return Err("Bot authority checkpoint changed concurrently.".to_owned());
            }
            let mut doc = read_json::<Value>(&self.path)?.unwrap_or_else(|| json!({}));
            if let Some(obj) = doc.as_object_mut() {
                obj.insert("value".to_owned(), Value::String(value.to_owned()));
            } else {
                doc = json!({ "value": value });
            }
            atomic_json(&self.path, &doc)?;
            #[cfg(unix)]
            {
                let _ignored = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600));
            }
            Ok(())
        })
        .map_err(|_| BotCapabilityUnavailableError::new())
    }
}

struct CliBotBootstrapMarker {
    path: PathBuf,
}

impl CliBotBootstrapMarker {
    fn new(agent_dir: &Path) -> Self {
        Self { path: agent_dir.join("authority").join("bot-bootstrap.json") }
    }

    fn read_unlocked(&self) -> Result<Option<BotCapabilityBootstrapMarkerState>, BotCapabilityUnavailableError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(BotCapabilityUnavailableError::new()),
        };
        let parsed: Value = serde_json::from_str(&text).map_err(|_| BotCapabilityUnavailableError::new())?;
        let Some(val) = parsed.get("value") else {
            return Ok(None);
        };
        if val.is_null() {
            return Ok(None);
        }
        let phase = match val.get("phase").and_then(Value::as_str) {
            Some("pending") => BootstrapMarkerPhase::Pending,
            Some("consumed") => BootstrapMarkerPhase::Consumed,
            _ => return Err(BotCapabilityUnavailableError::new()),
        };
        let Some(key_proof) = val.get("keyProof").and_then(Value::as_str) else {
            return Err(BotCapabilityUnavailableError::new());
        };
        Ok(Some(BotCapabilityBootstrapMarkerState { phase, key_proof: key_proof.to_owned() }))
    }
}

impl BotCapabilityBootstrapMarker for CliBotBootstrapMarker {
    fn load(&self) -> Result<Option<BotCapabilityBootstrapMarkerState>, BotCapabilityUnavailableError> {
        with_exclusive_file_lock(&self.path, || self.read_unlocked().map_err(|e| e.to_string()))
            .map_err(|_| BotCapabilityUnavailableError::new())
    }

    fn store(
        &self,
        next: &BotCapabilityBootstrapMarkerState,
        expected: Option<&BotCapabilityBootstrapMarkerState>,
    ) -> Result<(), BotCapabilityUnavailableError> {
        with_exclusive_file_lock(&self.path, || {
            let current = self.read_unlocked().map_err(|e| e.to_string())?;
            if current.as_ref() != expected {
                return Err("Bot authority checkpoint changed concurrently.".to_owned());
            }
            atomic_json(&self.path, &json!({ "value": { "phase": next.phase.as_str(), "keyProof": next.key_proof } }))
        })
        .map_err(|_| BotCapabilityUnavailableError::new())
    }
}

#[derive(Clone)]
struct CliBotCatalogAdapter {
    service: Arc<BotCapabilityCatalogMainService>,
}

impl AppCatalogPort for CliBotCatalogAdapter {
    fn snapshot(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        retained_bindings: &[AppBotBinding],
        retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        let bindings = retained_bindings
            .iter()
            .map(AppBotBinding::to_bound)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let retained: Vec<BotRetainedProvider> = retained_providers
            .iter()
            .map(|r| BotRetainedProvider {
                source_provider_id: r.source_provider_id.clone(),
                source_model_id: r.source_model_id.clone(),
            })
            .collect();
        self.service
            .snapshot(&CatalogSnapshotInput {
                audience_id,
                retained_bindings: Some(&bindings),
                retained_providers: Some(&retained),
                signal: None,
                bot_id,
            })
            .map(AppCatalogSnapshot::from_capability_snapshot)
            .map_err(|e| BotApplicationError::Other(e.to_string()))
    }

    fn snapshot_for_runtime(
        &self,
        bot_id: Option<&str>,
        retained_bindings: &[AppBotBinding],
        retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        self.snapshot("cli:runtime", bot_id, retained_bindings, retained_providers)
    }

    fn bind_custom(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        selection: &BotCustomSelection,
        catalog_revision: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<AppBotBinding, BotApplicationError> {
        let bound = self
            .service
            .bind_custom(&BindCustomInput {
                audience_id,
                selection,
                catalog_revision,
                retained_bindings: None,
                signal: None,
                bot_id,
                snapshot: snapshot.full_snapshot.as_ref(),
            })
            .map_err(|e| BotApplicationError::Other(e.to_string()))?;
        AppBotBinding::from_bound(&bound)
    }

    fn reconcile(
        &self,
        binding: &AppBotBinding,
        audience_id: &str,
        bot_id: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<String, BotApplicationError> {
        let bound = binding
            .to_bound()?
            .ok_or_else(|| BotApplicationError::Other("This Bot's saved access could not be read.".to_owned()))?;
        self.service
            .reconcile(
                &bound,
                &ReconcileCatalogInput { audience_id, bot_id, signal: None, snapshot: snapshot.full_snapshot.as_ref() },
            )
            .map(|r| r.state)
            .map_err(|e| BotApplicationError::Other(e.to_string()))
    }
}

/// Reads configured providers from `<agentDir>/models.json` and `<agentDir>/config.json` for Bot
/// catalog discovery and model availability checks.
fn load_cli_bot_providers(agent_dir: &Path) -> Vec<ProviderConfig> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for file_name in ["models.json", "config.json"] {
        let Ok(Some(doc)) = read_json::<Value>(&agent_dir.join(file_name)) else {
            continue;
        };
        if let Some(arr) = doc.get("providers").and_then(Value::as_array) {
            for item in arr {
                let Some(obj) = item.as_object() else { continue };
                let Some(id) = obj.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                    continue;
                };
                if !seen.insert(id.to_owned()) {
                    continue;
                }
                let mut models = Vec::new();
                if let Some(dm) = obj.get("defaultModel").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                    models.push(dm.to_owned());
                }
                if let Some(list) = obj.get("models").and_then(Value::as_array) {
                    for m in list {
                        let m_id = m.as_str().or_else(|| m.get("id").and_then(Value::as_str));
                        if let Some(mid) = m_id.filter(|s| !s.trim().is_empty())
                            && !models.iter().any(|existing| existing == mid)
                        {
                            models.push(mid.to_owned());
                        }
                    }
                }
                if models.is_empty() {
                    continue;
                }
                let needs_key = obj.get("needsKey").and_then(Value::as_bool).unwrap_or(false);
                let has_key = obj
                    .get("hasKey")
                    .and_then(Value::as_bool)
                    .or_else(|| obj.get("apiKey").and_then(Value::as_str).map(|s| !s.trim().is_empty()))
                    .unwrap_or(!needs_key);
                out.push(ProviderConfig {
                    id: id.to_owned(),
                    label: obj.get("label").and_then(Value::as_str).unwrap_or(id).to_owned(),
                    kind: obj.get("kind").and_then(Value::as_str).unwrap_or("openai").to_owned(),
                    deployment: obj.get("deployment").and_then(Value::as_str).map(str::to_owned),
                    base_url: obj.get("baseUrl").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    models,
                    model_metadata: HashMap::new(),
                    needs_key: Some(needs_key),
                    has_key: Some(has_key),
                    is_builtin: obj.get("isBuiltin").and_then(Value::as_bool),
                });
            }
        } else if let Some(map) = doc.get("providers").and_then(Value::as_object) {
            for (id, item) in map {
                if id.is_empty() || !seen.insert(id.clone()) {
                    continue;
                }
                let Some(obj) = item.as_object() else { continue };
                let mut models = Vec::new();
                if let Some(list) = obj.get("models").and_then(Value::as_array) {
                    for m in list {
                        let m_id = m.as_str().or_else(|| m.get("id").and_then(Value::as_str));
                        if let Some(mid) = m_id.filter(|s| !s.trim().is_empty())
                            && !models.iter().any(|existing| existing == mid)
                        {
                            models.push(mid.to_owned());
                        }
                    }
                }
                if models.is_empty() {
                    continue;
                }
                out.push(ProviderConfig {
                    id: id.clone(),
                    label: obj.get("label").and_then(Value::as_str).unwrap_or(id).to_owned(),
                    kind: obj.get("api").and_then(Value::as_str).unwrap_or("openai").to_owned(),
                    deployment: None,
                    base_url: obj.get("baseUrl").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    models,
                    model_metadata: HashMap::new(),
                    needs_key: Some(false),
                    has_key: Some(true),
                    is_builtin: None,
                });
            }
        }
    }
    out
}

fn parse_bot_access_update_value(value: &Value) -> Result<AppBotAccessUpdate, String> {
    let mode = value.get("accessMode").or_else(|| value.get("mode")).and_then(Value::as_str).unwrap_or("");
    let catalog_revision = value.get("catalogRevision").and_then(Value::as_str).unwrap_or("").to_owned();
    let vision_model = value.get("visionModel").and_then(|v| {
        let pid = v.get("providerId").and_then(Value::as_str)?;
        let mid = v.get("modelId").and_then(Value::as_str)?;
        Some((pid.to_owned(), mid.to_owned()))
    });
    match mode {
        "full" => Ok(AppBotAccessUpdate {
            access_mode: "full".to_owned(),
            catalog_revision,
            confirmed_foreground: value.get("confirmedForeground").and_then(Value::as_bool),
            web_search_enabled: value.get("webSearchEnabled").and_then(Value::as_bool),
            provider_id: value.get("providerId").and_then(Value::as_str).map(str::to_owned),
            model_id: value.get("modelId").and_then(Value::as_str).map(str::to_owned),
            custom: None,
            vision_model,
        }),
        "custom" => {
            let custom = value
                .get("custom")
                .cloned()
                .map(serde_json::from_value::<BotCustomSelection>)
                .transpose()
                .map_err(|e| format!("Invalid custom Bot access selection: {e}"))?;
            Ok(AppBotAccessUpdate {
                access_mode: "custom".to_owned(),
                catalog_revision,
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom,
                vision_model,
            })
        }
        _ => Err("Bot access must specify accessMode \"full\" or \"custom\".".to_owned()),
    }
}

struct CliRemoteBotPort {
    app: BotApplicationService,
    chats: Arc<ChatStore>,
    initialized: OnceCell<()>,
}

impl CliRemoteBotPort {
    async fn ensure_init(&self) -> Result<(), BotServiceError> {
        let app = self.app.clone();
        self.initialized
            .get_or_try_init(|| async move {
                tokio::task::spawn_blocking(move || app.initialize())
                    .await
                    .map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?
                    .map_err(BotServiceError::from)
            })
            .await
            .copied()
    }
}

impl BotApplicationPort for CliRemoteBotPort {
    fn list(&self) -> BoxFut<'_, Result<Vec<BotDefinition>, BotServiceError>> {
        Box::pin(async move {
            self.ensure_init().await?;
            let app = self.app.clone();
            tokio::task::spawn_blocking(move || app.list())
                .await
                .map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?
                .map_err(BotServiceError::from)
        })
    }

    fn get<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Option<BotDefinition>, BotServiceError>> {
        let bot_id = bot_id.to_owned();
        Box::pin(async move {
            self.ensure_init().await?;
            let app = self.app.clone();
            tokio::task::spawn_blocking(move || app.get(&bot_id))
                .await
                .map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?
                .map_err(BotServiceError::from)
        })
    }

    fn create_bot<'a>(
        &'a self,
        audience_id: &'a str,
        bot: BotCreateInput,
        access: Option<aiden_json::Value>,
    ) -> BoxFut<'a, Result<BotDefinition, BotServiceError>> {
        let audience_id = audience_id.to_owned();
        Box::pin(async move {
            self.ensure_init().await?;
            let parsed_access = access
                .as_ref()
                .map(|v| parse_bot_access_update_value(&aiden_json_to_serde(v)))
                .transpose()
                .map_err(|_| BotServiceError::CapabilityValidation)?;
            let app = self.app.clone();
            tokio::task::spawn_blocking(move || {
                app.create_bot(CreateBotApplicationInput {
                    audience_id,
                    bot_id: None,
                    bot,
                    preset_id: None,
                    source: None,
                    access: parsed_access,
                    grant_full_web_search: false,
                })
            })
            .await
            .map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?
            .map_err(BotServiceError::from)
        })
    }

    fn update_bot(&self, input: BotUpdateInput) -> BoxFut<'_, Result<BotDefinition, BotServiceError>> {
        Box::pin(async move {
            self.ensure_init().await?;
            let app = self.app.clone();
            tokio::task::spawn_blocking(move || app.update_bot(&input))
                .await
                .map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?
                .map_err(BotServiceError::from)
        })
    }

    fn create_chat(&self, input: BotChatCreate) -> BoxFut<'_, Result<aiden_json::Object, BotServiceError>> {
        Box::pin(async move {
            self.ensure_init().await?;
            let app = self.app.clone();
            let chats = Arc::clone(&self.chats);
            let created = tokio::task::spawn_blocking(move || {
                app.create_chat(&CreateBotChatInput {
                    audience_id: input.audience_id,
                    bot_id: input.bot_id,
                    provider_id: input.provider_id,
                    model: input.model,
                    chat_id: None,
                    assert_current: None,
                })
            })
            .await
            .map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?
            .map_err(BotServiceError::from)?;
            let stored = chats
                .get(&created.id)
                .map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?
                .ok_or(BotServiceError::Unavailable)?;
            Ok(stored)
        })
    }

    fn canonical_chat<'a>(
        &'a self,
        bot_id: &'a str,
    ) -> BoxFut<'a, Result<Option<aiden_json::Object>, BotServiceError>> {
        let bot_id = bot_id.to_owned();
        Box::pin(async move {
            self.ensure_init().await?;
            let chats = Arc::clone(&self.chats);
            let list = chats.list(None).map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?;
            Ok(list.into_iter().find(|c| c.get("botId").and_then(aiden_json::Value::as_str) == Some(bot_id.as_str())))
        })
    }

    fn capability_catalog<'a>(
        &'a self,
        audience_id: &'a str,
        bot_id: Option<&'a str>,
    ) -> BoxFut<'a, Result<aiden_json::Value, BotServiceError>> {
        let audience_id = audience_id.to_owned();
        let bot_id = bot_id.map(str::to_owned);
        Box::pin(async move {
            self.ensure_init().await?;
            let app = self.app.clone();
            let cat = tokio::task::spawn_blocking(move || app.capability_catalog(&audience_id, bot_id.as_deref()))
                .await
                .map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?
                .map_err(BotServiceError::from)?;
            let raw = serde_json::to_string(&cat).map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?;
            aiden_json::parse(&raw).map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))
        })
    }

    fn bot_access<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<aiden_json::Value, BotServiceError>> {
        let bot_id = bot_id.to_owned();
        Box::pin(async move {
            self.ensure_init().await?;
            let app = self.app.clone();
            let view = tokio::task::spawn_blocking(move || app.bot_access(&bot_id))
                .await
                .map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?
                .map_err(BotServiceError::from)?;
            let raw = serde_json::to_string(&view).map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?;
            aiden_json::parse(&raw).map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))
        })
    }

    fn update_bot_access(&self, change: BotAccessChange) -> BoxFut<'_, Result<aiden_json::Value, BotServiceError>> {
        Box::pin(async move {
            self.ensure_init().await?;
            let access = parse_bot_access_update_value(&aiden_json_to_serde(&change.access))
                .map_err(|_| BotServiceError::CapabilityValidation)?;
            let app = self.app.clone();
            let view = tokio::task::spawn_blocking(move || {
                app.update_bot_access(&UpdateBotAccessInput {
                    audience_id: change.audience_id,
                    bot_id: change.bot_id,
                    expected_revision: change.expected_revision,
                    access,
                    refuse_drifted_grants: None,
                    no_wider_than_full: change.no_wider_than_full,
                })
            })
            .await
            .map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?
            .map_err(BotServiceError::from)?;
            let raw = serde_json::to_string(&view).map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))?;
            aiden_json::parse(&raw).map_err(|e| BotServiceError::Host(HostError::msg(e.to_string())))
        })
    }
}

/// Filename of the CLI durable Bot mode marker inside `<agentDir>`.
pub const CLI_DURABLE_BOT_MARKER: &str = "bot-durable-v1.json";

/// Reads the durable Bot mode marker (`Ok(Some("preparing" | "enabled"))`, `Ok(None)` when absent,
/// or `Err(...)` when the marker exists on disk but is unreadable or corrupt — fail closed).
///
/// # Errors
/// Returns an error if the marker file exists on disk but cannot be read or parsed.
pub fn cli_durable_bot_marker(agent_dir: &Path) -> Result<Option<String>, String> {
    let path = agent_dir.join(CLI_DURABLE_BOT_MARKER);
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("Cannot read durable Bot marker: {e}"))?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| format!("Cannot parse durable Bot marker: {e}"))?;
    let state =
        val.get("state").and_then(Value::as_str).ok_or_else(|| "Durable Bot marker is missing state.".to_owned())?;
    Ok(Some(state.to_owned()))
}

fn read_durable_bot_marker(agent_dir: &Path) -> Result<Option<String>, String> {
    cli_durable_bot_marker(agent_dir)
}

#[derive(Default)]
struct LegacyBotFenceState {
    shared_active: usize,
    exclusive_requested: bool,
    switched: bool,
    notify: Arc<tokio::sync::Notify>,
}

/// Shared/exclusive fence gating legacy Bot chat writes during `bots enable-durable`.
#[derive(Clone, Default)]
pub struct LegacyBotChatFence {
    inner: Arc<tokio::sync::Mutex<LegacyBotFenceState>>,
}

/// RAII shared guard held across an admitted legacy Bot chat write.
pub struct LegacyBotChatGuard {
    inner: Arc<tokio::sync::Mutex<LegacyBotFenceState>>,
}

impl Drop for LegacyBotChatGuard {
    fn drop(&mut self) {
        let inner = Arc::clone(&self.inner);
        if let Ok(mut g) = inner.try_lock() {
            g.shared_active = g.shared_active.saturating_sub(1);
            if g.shared_active == 0 {
                g.notify.notify_waiters();
            }
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let mut g = inner.lock().await;
                g.shared_active = g.shared_active.saturating_sub(1);
                if g.shared_active == 0 {
                    g.notify.notify_waiters();
                }
            });
        }
    }
}

impl LegacyBotChatFence {
    /// Creates an open legacy Bot chat fence.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether the fence is currently switching to durable mode or already switched.
    pub fn is_switching_or_switched(&self) -> bool {
        self.inner.try_lock().is_ok_and(|g| g.exclusive_requested || g.switched)
    }

    /// Admits a legacy Bot chat write; fails closed if a switch is in progress or complete.
    pub async fn enter_shared(&self) -> Result<LegacyBotChatGuard, String> {
        let mut g = self.inner.lock().await;
        if g.switched || g.exclusive_requested {
            return Err(aiden_remote_server::chats::LEGACY_BOT_TURN_MESSAGE.to_owned());
        }
        g.shared_active += 1;
        Ok(LegacyBotChatGuard { inner: Arc::clone(&self.inner) })
    }

    /// Exclusively runs the `enable-durable` switch after draining already-admitted writes up to
    /// `drain_ms`. Restores the fence unchanged if draining times out or `f` fails.
    pub async fn run_exclusive<F, Fut, T>(&self, drain_ms: u64, f: F) -> Result<T, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, String>>,
    {
        {
            let mut g = self.inner.lock().await;
            if g.switched {
                drop(g);
                return f().await;
            }
            if g.exclusive_requested {
                return Err("Durable Bot migration is already in progress.".to_owned());
            }
            g.exclusive_requested = true;
        }
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + Duration::from_millis(drain_ms);
        loop {
            let notify = {
                let g = self.inner.lock().await;
                if g.shared_active == 0 {
                    break;
                }
                Arc::clone(&g.notify)
            };
            let now = clock.monotonic();
            if now >= deadline {
                let mut g = self.inner.lock().await;
                g.exclusive_requested = false;
                g.notify.notify_waiters();
                return Err("Timed out waiting for active legacy Bot chat writes to finish.".to_owned());
            }
            let _ignored = tokio::time::timeout(deadline - now, notify.notified()).await;
        }
        match f().await {
            Ok(val) => {
                let mut g = self.inner.lock().await;
                g.switched = true;
                g.notify.notify_waiters();
                Ok(val)
            }
            Err(err) => {
                let mut g = self.inner.lock().await;
                g.exclusive_requested = false;
                g.notify.notify_waiters();
                Err(err)
            }
        }
    }
}

/// Enables durable Bots atomically under [`LegacyBotChatFence`]: drains admitted writes, cancels
/// running legacy Bot chats, writes `"preparing"`, backs up legacy Bot chats & session journals
/// into `0600` `legacy-chats.json` + `recovery.json`, seeds each Bot's durable session with
/// migrated history, and writes `"enabled"`. Cleanly retries from `"preparing"` into a fresh backup
/// directory without wedging the profile.
///
/// # Errors
/// Returns an error if draining times out or any backup read/write fails.
pub async fn enable_cli_durable_bots(
    agent_dir: &Path,
    daemon: &Arc<DaemonChats>,
    fence: &LegacyBotChatFence,
    drain_ms: u64,
) -> Result<Value, String> {
    let dir = agent_dir.to_path_buf();
    let daemon_c = Arc::clone(daemon);
    fence
        .run_exclusive(drain_ms, move || async move {
            let marker_file = dir.join(CLI_DURABLE_BOT_MARKER);
            if marker_file.exists() {
                let raw =
                    fs::read_to_string(&marker_file).map_err(|e| format!("Cannot read durable Bot marker: {e}"))?;
                let existing: Value =
                    serde_json::from_str(&raw).map_err(|e| format!("Cannot parse durable Bot marker: {e}"))?;
                if existing.get("state").and_then(Value::as_str) == Some("enabled") {
                    return Ok(existing);
                }
                // Note: a prior `"preparing"` marker is retried cleanly into a fresh backup dir!
            }

            let svc_dir = dir.join("bot-service");
            ensure_private_dir_0700(&svc_dir)?;
            let all_chats = daemon_c.chat_store.list(None).map_err(|e| e.to_string())?;
            let mut legacy_bot_chats: Vec<Value> = Vec::new();
            for summary in all_chats {
                if summary.get("botId").and_then(aiden_json::Value::as_str).is_some()
                    && let Some(cid) = summary.get("id").and_then(aiden_json::Value::as_str)
                {
                    let full = daemon_c.chat_store.get(cid).map_err(|e| e.to_string())?.unwrap_or(summary);
                    legacy_bot_chats.push(aiden_json_to_serde(&aiden_json::Value::Object(full)));
                }
            }

            for c in &legacy_bot_chats {
                if let Some(cid) = c.get("id").and_then(Value::as_str) {
                    daemon_c.cancel_chat(cid, "chat_deletion").await;
                    let _ = daemon_c.wait_for_chat_idle(cid).await;
                }
            }

            let now = SystemClock::new().now_ms();
            let backup_parent = dir.join("bot-migration-backups");
            let backup_dir =
                backup_parent.join(format!("backup-{now}-{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..8]));
            let preparing = json!({
                "version": 1,
                "state": "preparing",
                "startedAt": now,
                "backupDir": backup_dir.to_string_lossy(),
            });
            atomic_json(&marker_file, &preparing)?;

            let mut journals: Map<String, Value> = Map::new();
            let mut enriched_chats: Vec<Value> = Vec::with_capacity(legacy_bot_chats.len());
            for c in &legacy_bot_chats {
                let mut entry = c.clone();
                if let Some(cid) = c.get("id").and_then(Value::as_str) {
                    let sp = daemon_c.session_path(cid);
                    if fs::symlink_metadata(&sp).is_ok() {
                        let bytes = fs::read(&sp).map_err(|e| format!("Failed reading legacy journal: {e}"))?;
                        journals.insert(
                            cid.to_owned(),
                            Value::String(base64::engine::general_purpose::STANDARD.encode(&bytes)),
                        );
                        if let Some(obj) = entry.as_object_mut() {
                            obj.insert(
                                "journal".to_owned(),
                                Value::String(String::from_utf8_lossy(&bytes).into_owned()),
                            );
                        }
                    }
                }
                enriched_chats.push(entry);
            }

            ensure_private_dir_0700(&backup_parent)?;
            ensure_private_dir_0700(&backup_dir)?;
            let legacy_chats_file = backup_dir.join("legacy-chats.json");
            let recovery_file = backup_dir.join("recovery.json");

            let chats_doc = json!({
                "version": 1,
                "backedUpAt": SystemClock::new().now_ms(),
                "chats": enriched_chats,
            });
            atomic_json(&legacy_chats_file, &chats_doc)?;
            #[cfg(unix)]
            {
                fs::set_permissions(&legacy_chats_file, fs::Permissions::from_mode(0o600))
                    .map_err(|e| e.to_string())?;
            }

            let recovery_doc = json!({
                "version": 1,
                "backedUpAt": SystemClock::new().now_ms(),
                "chatIds": legacy_bot_chats
                    .iter()
                    .filter_map(|c| c.get("id").and_then(Value::as_str))
                    .collect::<Vec<_>>(),
                "journals": journals,
            });
            atomic_json(&recovery_file, &recovery_doc)?;
            #[cfg(unix)]
            {
                fs::set_permissions(&recovery_file, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
            }

            // Seed each Bot's durable session history from its legacy chats without overwriting
            // an already-seeded session.
            let durable_dir = svc_dir.join("sessions");
            ensure_private_dir_0700(&durable_dir)?;
            let mut by_bot: HashMap<String, Vec<Value>> = HashMap::new();
            for c in &legacy_bot_chats {
                if let Some(bid) = c.get("botId").and_then(Value::as_str)
                    && let Some(msgs) = c.get("messages").and_then(Value::as_array)
                {
                    by_bot.entry(bid.to_owned()).or_default().extend(msgs.iter().cloned());
                }
            }
            for (bid, msgs) in by_bot {
                let sfile = durable_dir.join(format!("{bid}.json"));
                if !sfile.exists() {
                    let doc = json!({
                        "version": 1,
                        "botId": bid,
                        "status": "idle",
                        "entries": msgs,
                        "completedRequestIds": [],
                        "runningSubmission": null,
                        "interruptedSubmission": null,
                    });
                    atomic_json(&sfile, &doc)?;
                    #[cfg(unix)]
                    {
                        let _ignored = fs::set_permissions(&sfile, fs::Permissions::from_mode(0o600));
                    }
                }
            }

            let enabled = json!({
                "version": 1,
                "state": "enabled",
                "enabled": true,
                "enabledAt": SystemClock::new().now_ms(),
                "backupDir": backup_dir.to_string_lossy(),
                "legacyChatsBackedUp": legacy_bot_chats.len(),
                "migratedChats": legacy_bot_chats.len(),
                "migratedChatCount": legacy_bot_chats.len(),
            });
            atomic_json(&marker_file, &enabled)?;
            Ok(enabled)
        })
        .await
}

type BotSignalListener = Arc<dyn Fn() + Send + Sync>;

/// Live Bot attention & recency signals (`CliBotSignals`).
#[derive(Clone, Default)]
pub struct CliBotSignals {
    inner: Arc<tokio::sync::RwLock<BotSignalsState>>,
    listeners: Arc<Mutex<Vec<BotSignalListener>>>,
}

#[derive(Default)]
struct BotSignalsState {
    needs_you: HashSet<String>,
    recency: HashMap<String, Value>,
}

impl CliBotSignals {
    /// Creates a new signal registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks or clears `needs_you` for `bot_id` and notifies listeners.
    pub async fn set_needs_you(&self, bot_id: &str, needs: bool) {
        {
            let mut g = self.inner.write().await;
            if needs {
                g.needs_you.insert(bot_id.to_owned());
            } else {
                g.needs_you.remove(bot_id);
            }
        }
        self.notify();
    }

    /// Updates recency for `bot_id` and notifies listeners.
    pub async fn record_activity(&self, bot_id: &str, last_active_at: i64, last_turn_end: Value) {
        {
            let mut g = self.inner.write().await;
            g.recency
                .insert(bot_id.to_owned(), json!({ "lastActiveAt": last_active_at, "lastTurnEnd": last_turn_end }));
        }
        self.notify();
    }

    /// Returns the subset of `bot_ids` currently waiting on the person.
    pub async fn bot_needs_you(&self, bot_ids: &[String]) -> HashSet<String> {
        let g = self.inner.read().await;
        bot_ids.iter().filter(|id| g.needs_you.contains(*id)).cloned().collect()
    }

    /// Returns recency records for `bot_ids`.
    pub async fn bot_recency(&self, bot_ids: &[String]) -> HashMap<String, Value> {
        let g = self.inner.read().await;
        bot_ids.iter().filter_map(|id| g.recency.get(id).map(|v| (id.clone(), v.clone()))).collect()
    }

    /// Registers a change listener.
    pub fn on_change<F>(&self, cb: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::new(cb));
    }

    fn notify(&self) {
        let list = self.listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for cb in list {
            cb();
        }
    }
}

/// Deep-cloned immutable fork context snapshot for a durable Bot turn or subagent.
#[derive(Debug, Clone)]
pub struct DurableBotToolContext {
    /// Owning Bot id.
    pub bot_id: String,
    /// Deep-cloned conversation entries snapshot.
    pub messages: Vec<Value>,
    /// Deep-cloned attachment references snapshot.
    pub attachments: Vec<Value>,
}

/// Builds an immutable deep-cloned tool context snapshot for a Bot turn.
pub fn cli_durable_bot_tool_context(bot_id: &str, messages: &[Value], attachments: &[Value]) -> DurableBotToolContext {
    DurableBotToolContext { bot_id: bot_id.to_owned(), messages: messages.to_vec(), attachments: attachments.to_vec() }
}

/// Capabilities exposed by CLI Remote Bot sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliRemoteBotSessionCapabilities {
    /// Routines supported.
    pub supports_routines: bool,
    /// Presets supported.
    pub supports_presets: bool,
    /// Bot memory supported.
    pub supports_memory: bool,
    /// Proactive wake-ups (false on CLI).
    pub supports_proactive: bool,
    /// Attachments (false on CLI durable sessions).
    pub supports_attachments: bool,
    /// Activity stream (false on CLI durable sessions).
    pub supports_activity: bool,
}

/// Shared 60-minute wall-clock budget for all subagent helpers launched during one Bot turn
/// (`BOT_SUBAGENT_BUDGET_MS` in `packages/cli/src/bot-subagents.ts`).
pub const BOT_SUBAGENT_BUDGET_MS: i64 = 60 * 60 * 1_000;

fn clone_assembled_child_tool(t: &AssembledChildTool) -> AssembledChildTool {
    AssembledChildTool {
        name: t.name.clone(),
        label: t.label.clone(),
        description: t.description.clone(),
        parameters: t.parameters.clone(),
        execute: Arc::clone(&t.execute),
    }
}

/// Live Bot subagent tool (`createBotSubagentTool` in `packages/cli/src/bot-subagents.ts`):
/// - Filters parent tools strictly to read-only [`SUBAGENT_READ_TOOL_NAMES`] (`read_file`,
///   `list_dir`, `glob`, `grep`); helpers can NEVER mutate files or run shell commands.
/// - Shares a single 60-minute [`aiden_core::Clock`] budget across all helper calls in one Bot turn.
/// - Revalidates Bot authority before launching and before every child tool call.
/// - Delegates execution directly to live [`run_cli_subagent`].
#[derive(Clone)]
pub struct BotSubagentTool {
    turn_started_ms: i64,
    clock: Arc<dyn aiden_core::Clock>,
    agent_dir: PathBuf,
    workspace_root: PathBuf,
    model_provider: String,
    model_id: String,
    model_override: Option<aiden_pi_ai::Model>,
    stream_fn: Option<Arc<dyn aiden_agent_core::StreamFn>>,
    read_tools: Arc<Vec<AssembledChildTool>>,
    revalidate: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    env: HashMap<String, String>,
}

impl BotSubagentTool {
    /// Creates a new live Bot subagent tool scoped to one Bot turn starting at `clock.now_ms()`.
    #[allow(clippy::too_many_arguments)]
    pub fn new<R>(
        clock: Arc<dyn aiden_core::Clock>,
        agent_dir: PathBuf,
        workspace_root: PathBuf,
        model_provider: String,
        model_id: String,
        model_override: Option<aiden_pi_ai::Model>,
        stream_fn: Option<Arc<dyn aiden_agent_core::StreamFn>>,
        parent_tools: Vec<AssembledChildTool>,
        revalidate_before_effect: R,
        env: HashMap<String, String>,
    ) -> Self
    where
        R: Fn() -> Result<(), String> + Send + Sync + 'static,
    {
        let turn_started_ms = clock.now_ms();
        let read_tools: Vec<AssembledChildTool> =
            parent_tools.into_iter().filter(|tool| SUBAGENT_READ_TOOL_NAMES.contains(&tool.name.as_str())).collect();
        Self {
            turn_started_ms,
            clock,
            agent_dir,
            workspace_root,
            model_provider,
            model_id,
            model_override,
            stream_fn,
            read_tools: Arc::new(read_tools),
            revalidate: Arc::new(revalidate_before_effect),
            env,
        }
    }

    /// Returns the names of tools available to this Bot's subagent helpers (read-only only).
    pub fn exposed_tool_names(&self) -> Vec<String> {
        self.read_tools.iter().map(|t| t.name.clone()).collect()
    }

    /// Runs one helper investigation against the shared 60-minute Bot turn clock, returning
    /// [`BOT_SUBAGENT_LIMIT_REACHED_RESULT`] with zero provider calls once the budget is exhausted.
    pub async fn invoke(
        &self,
        prompt: &str,
        fork_messages: Vec<Message>,
        cancel: CancellationToken,
    ) -> Result<SubagentTaskResult, String> {
        (self.revalidate)()?;
        let elapsed = self.clock.now_ms().saturating_sub(self.turn_started_ms);
        if elapsed >= BOT_SUBAGENT_BUDGET_MS {
            return Ok(SubagentTaskResult {
                role: SubagentRole::Scout,
                label: "Bot helper".to_owned(),
                status: SubagentTaskStatus::TimedOut,
                summary: BOT_SUBAGENT_LIMIT_REACHED_RESULT.to_owned(),
                summary_truncated: None,
                warning: Some(BOT_SUBAGENT_LIMIT_REACHED_RESULT.to_owned()),
                structured_output: None,
                structured_output_status: None,
                structured_output_source: None,
                output_schema_digest: None,
                acceptance_status: None,
                acceptance_blockers: None,
                lsp_blocker_count: None,
                lsp_blockers: None,
                usage: None,
                watchdog_status: None,
                changed_files: None,
            });
        }
        let remaining_ms = (BOT_SUBAGENT_BUDGET_MS - elapsed) as u64;
        let reval = Arc::clone(&self.revalidate);
        let cancel_for_tool = cancel.clone();
        let before_tool: crate::serve_hosts::CliSubagentBeforeToolFn = Arc::new(move |_name, _id, _args| {
            let reval = Arc::clone(&reval);
            let cancel = cancel_for_tool.clone();
            Box::pin(async move {
                if cancel.is_cancelled() {
                    return Err("Bot helper cancelled.".to_owned());
                }
                reval()
            })
        });
        let output = run_cli_subagent(CliSubagentRunInput {
            agent_dir: self.agent_dir.clone(),
            config_dir: None,
            home_dir: None,
            workspace_root: self.workspace_root.clone(),
            role: SubagentRole::Scout,
            label: "Bot helper".to_owned(),
            task: prompt.to_owned(),
            runtime_provider_id: Some(self.model_provider.clone()),
            model_provider: self.model_provider.clone(),
            model_id: self.model_id.clone(),
            context_mode: if fork_messages.is_empty() {
                SubagentContextModeV2::Fresh
            } else {
                SubagentContextModeV2::Fork
            },
            initial_messages: fork_messages,
            workspace_read: !self.read_tools.is_empty(),
            workspace_write: false,
            shell: false,
            permission: "read-only".to_owned(),
            acceptance_attestation_required: false,
            custom_agent: None,
            output_schema: None,
            v2_authority: None,
            current_v2_authority: None,
            memory_store: None,
            memory_scope_key: None,
            memory_agent_name: None,
            response_model_verification: Some(crate::serve_hosts::CliSubagentModelVerifyOptions {
                enabled: false,
                aliases: Default::default(),
            }),
            budgets: CliSubagentBudgets { deadline_ms: remaining_ms, ..CliSubagentBudgets::default() },
            tools: self.read_tools.iter().map(clone_assembled_child_tool).collect(),
            before_tool: Some(before_tool),
            cancel,
            steer_rx: None,
            safe_boundary: None,
            transcript: None,
            stream_fn: self.stream_fn.clone(),
            model_override: self.model_override.clone(),
            env: self.env.clone(),
        })
        .await;
        Ok(output.result)
    }
}

/// Convenience constructor matching `createBotSubagentTool` (`packages/cli/src/bot-subagents.ts`).
#[allow(clippy::too_many_arguments)]
pub fn create_bot_subagent_tool<R>(
    clock: Arc<dyn aiden_core::Clock>,
    agent_dir: PathBuf,
    workspace_root: PathBuf,
    model_provider: String,
    model_id: String,
    model_override: Option<aiden_pi_ai::Model>,
    stream_fn: Option<Arc<dyn aiden_agent_core::StreamFn>>,
    parent_tools: Vec<AssembledChildTool>,
    revalidate_before_effect: R,
    env: HashMap<String, String>,
) -> BotSubagentTool
where
    R: Fn() -> Result<(), String> + Send + Sync + 'static,
{
    BotSubagentTool::new(
        clock,
        agent_dir,
        workspace_root,
        model_provider,
        model_id,
        model_override,
        stream_fn,
        parent_tools,
        revalidate_before_effect,
        env,
    )
}

struct ActiveDurableTurn {
    submission_id: String,
    cancel: CancellationToken,
}

struct DurableTurnParams<'a> {
    bot_id: &'a str,
    bot: &'a Value,
    grant: &'a Value,
    session: &'a Value,
    user_text: &'a str,
    attachments: Option<&'a [Value]>,
    request_id: Option<&'a str>,
    chain_depth: u32,
    cancel: &'a CancellationToken,
}

struct DurableTurnOutcome {
    reply_text: String,
    turn_entries: Vec<Value>,
}

struct DurableTurnError {
    message: String,
    partial_entries: Vec<Value>,
}

impl From<String> for DurableTurnError {
    fn from(message: String) -> Self {
        Self { message, partial_entries: Vec::new() }
    }
}

#[derive(Debug, Clone)]
struct PendingBotApproval {
    wait_id: String,
    bot_id: String,
    summary: String,
    created_at: i64,
    responder: Arc<Mutex<Option<tokio::sync::oneshot::Sender<bool>>>>,
}

fn pin_dir_identity(path: &Path) -> Option<PinnedWorkspaceRootIdentity> {
    let meta = fs::metadata(path).ok()?;
    Some(PinnedWorkspaceRootIdentity { device: meta.dev().to_string(), inode: meta.ino().to_string() })
}

fn compute_bot_message_cost_usd(msg: &AssistantMessage, model: &aiden_pi_ai::Model) -> f64 {
    if msg.usage.cost.total.is_finite() && msg.usage.cost.total > 0.0 {
        return msg.usage.cost.total;
    }
    let input = msg.usage.input.max(0.0);
    let output = msg.usage.output.max(0.0);
    let cache_read = msg.usage.cache_read.max(0.0);
    let cache_write = msg.usage.cache_write.max(0.0);
    let computed = (input * model.cost.input
        + output * model.cost.output
        + cache_read * model.cost.cache_read
        + cache_write * model.cost.cache_write)
        / 1_000_000.0;
    if computed.is_finite() && computed > 0.0 { computed } else { 0.0 }
}

#[allow(clippy::too_many_arguments)]
fn build_durable_bot_admission(
    bot_id: &str,
    working_dir: &Path,
    provider_id: &str,
    model_id: &str,
    shell_enabled: bool,
    bot_home: bool,
    access_mode: &str,
    revalidate: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
) -> BotToolAdmissionPort {
    let inc = pin_dir_identity(working_dir)
        .unwrap_or(PinnedWorkspaceRootIdentity { device: "0".to_owned(), inode: "0".to_owned() });
    let authority = BotRuntimeEffectiveAuthority {
        audience_id: CLI_BOT_OWNER_AUDIENCE_ID.to_owned(),
        bot_id: bot_id.to_owned(),
        chat_id: format!("durable:{bot_id}"),
        access_mode: access_mode.to_owned(),
        bot_policy: BotRuntimePolicyStamp { revision: "live".to_owned(), epoch: "epoch:1".to_owned() },
        chat_policy: BotRuntimeChatPolicyStamp {
            mode: "inherit".to_owned(),
            revision: "live".to_owned(),
            epoch: "epoch:1".to_owned(),
        },
        catalog_revision: "live".to_owned(),
        provider: BotRuntimeProviderAuthority {
            source_provider_id: provider_id.to_owned(),
            source_model_id: model_id.to_owned(),
            connection_fingerprint: String::new(),
            provider_exact_fingerprint: String::new(),
            model_fingerprint: String::new(),
            model_exact_fingerprint: String::new(),
        },
        vision_provider: None,
        files: BotRuntimeFileAuthority {
            mode: if bot_home { BotRuntimeFileAuthorityMode::Scoped } else { BotRuntimeFileAuthorityMode::Off },
            bot_home,
            full_mac: None,
            approved_locations: Vec::new(),
        },
        shell: BotRuntimeShellAuthority { enabled: shell_enabled, shell_fingerprint: None, exact_fingerprint: None },
        connections: Vec::new(),
        skills: Vec::new(),
        other_capabilities: Vec::new(),
        managed_home: BotRuntimeManagedHomeAuthority {
            bot_id: bot_id.to_owned(),
            workspace_id: format!("bot:{bot_id}"),
            created_at: 0,
            incarnation: BotManagedWorkspaceIncarnation { device: inc.device, inode: inc.inode },
        },
        working_directory: working_dir.to_string_lossy().into_owned(),
    };
    BotToolAdmissionPort {
        authority,
        signal: BotAbortSignal::new(),
        revalidate_before_effect: revalidate,
        release: Arc::new(|| {}),
    }
}

async fn execute_spec_tool_protected(
    spec: &ToolSpec,
    admission: &BotToolAdmissionPort,
    call_id: &str,
    args: &Value,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let spec_c = spec.clone();
    let bot_sig = BotAbortSignal::new();
    let bot_sig_watch = bot_sig.clone();
    let abort_sig = aiden_approvals::coordinator::AbortSignal::new();
    let abort_watch = abort_sig.clone();
    let cancel_c = cancel.clone();
    let watcher = tokio::spawn(async move {
        cancel_c.cancelled().await;
        bot_sig_watch.abort("Bot turn cancelled.");
        abort_watch.abort();
    });
    let tool = protect_admitted_bot_tool(
        BotAgentTool {
            name: spec.name.clone(),
            label: spec.label.clone(),
            description: spec.description.clone(),
            execute: Arc::new(move |cid, params, sig| {
                if sig.aborted() {
                    return Err(sig.reason());
                }
                let call = SpecToolCall::new(cid.to_owned(), serde_to_aiden_json(&params));
                let res = spec_c.call(&call, Some(&abort_sig)).map_err(|e| e.message)?;
                Ok(res
                    .content
                    .iter()
                    .map(|c| match c {
                        SpecToolContent::Text(t) => t.as_str(),
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }),
        },
        admission,
        None,
    );
    let cid = call_id.to_owned();
    let args_c = args.clone();
    let result = tokio::task::spawn_blocking(move || tool.execute(&cid, args_c, &bot_sig))
        .await
        .map_err(|e| format!("Bot tool join error: {e}"))?;
    watcher.abort();
    result
}

fn build_user_pi_message(text: &str, attachments: Option<&[Value]>, supports_images: bool, ts: f64) -> Message {
    if supports_images
        && let Some(atts) = attachments
        && !atts.is_empty()
    {
        let mut parts: Vec<Content> = vec![Content::text(text.to_owned())];
        for att in atts {
            if att.get("type").and_then(Value::as_str) == Some("image")
                && let Some(data) = att.get("data").and_then(Value::as_str)
            {
                let mime = att.get("mimeType").and_then(Value::as_str).unwrap_or("image/png").to_owned();
                parts.push(Content::Image(ImageContent { data: data.to_owned(), mime_type: mime }));
            }
        }
        if parts.len() > 1 {
            return Message::User(UserMessage { content: MessageContent::Blocks(parts), timestamp: ts });
        }
    }
    Message::User(UserMessage { content: MessageContent::Text(text.to_owned()), timestamp: ts })
}

fn session_entry_to_pi_message(
    entry: &Value,
    provider_id: &str,
    model_id: &str,
    api: &str,
    supports_images: bool,
) -> Option<Message> {
    let role = entry.get("role").and_then(Value::as_str)?;
    let ts = entry.get("createdAt").and_then(Value::as_f64).unwrap_or(0.0);
    match role {
        "user" => {
            let content = entry.get("content").and_then(Value::as_str).unwrap_or("");
            let atts = entry.get("attachments").and_then(Value::as_array).map(Vec::as_slice);
            Some(build_user_pi_message(content, atts, supports_images, ts))
        }
        "assistant" => {
            let blocks: Vec<Content> = if let Some(raw_blocks) = entry.get("contentBlocks")
                && let Ok(parsed) = serde_json::from_value::<Vec<Content>>(raw_blocks.clone())
                && !parsed.is_empty()
            {
                parsed
            } else {
                let mut rebuilt: Vec<Content> = Vec::new();
                if let Some(thinking_blocks) = entry.get("thinkingBlocks").and_then(Value::as_array) {
                    for tb in thinking_blocks {
                        let thinking = tb.get("thinking").and_then(Value::as_str).unwrap_or("").to_owned();
                        let thinking_signature = tb
                            .get("thinkingSignature")
                            .or_else(|| tb.get("thinking_signature"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        let redacted = tb.get("redacted").and_then(Value::as_bool);
                        if !thinking.is_empty() || thinking_signature.is_some() || redacted == Some(true) {
                            rebuilt.push(Content::Thinking(ThinkingContent { thinking, thinking_signature, redacted }));
                        }
                    }
                }
                let text = entry.get("content").and_then(Value::as_str).unwrap_or("");
                if !text.is_empty() {
                    rebuilt.push(Content::text(text.to_owned()));
                }
                if let Some(tcs) = entry.get("toolCalls").and_then(Value::as_array) {
                    for tc in tcs {
                        let id = tc.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                        let name = tc.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                        let args_obj = tc
                            .get("arguments")
                            .map(serde_to_aiden_json)
                            .and_then(|v| v.as_object().cloned())
                            .unwrap_or_default();
                        let thought_signature = tc
                            .get("thoughtSignature")
                            .or_else(|| tc.get("thought_signature"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        let namespace = tc.get("namespace").and_then(Value::as_str).map(ToOwned::to_owned);
                        if !id.is_empty() && !name.is_empty() {
                            rebuilt.push(Content::ToolCall(ToolCall {
                                id,
                                name,
                                arguments: args_obj,
                                thought_signature,
                                arguments_error: None,
                                namespace,
                            }));
                        }
                    }
                }
                rebuilt
            };
            let stop_reason = if blocks.iter().any(|b| matches!(b, Content::ToolCall(_))) {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            };
            let mut msg = AssistantMessage::pending(
                &aiden_pi_ai::Model {
                    id: model_id.to_owned(),
                    name: model_id.to_owned(),
                    api: api.to_owned(),
                    provider: provider_id.to_owned(),
                    ..aiden_pi_ai::Model::default()
                },
                ts,
            );
            msg.content = blocks;
            msg.stop_reason = stop_reason;
            Some(Message::Assistant(msg))
        }
        "toolResult" | "tool" => {
            let tool_call_id = entry
                .get("toolCallId")
                .or_else(|| entry.get("tool_call_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let tool_name = entry.get("toolName").and_then(Value::as_str).unwrap_or("tool").to_owned();
            let content = entry.get("content").and_then(Value::as_str).unwrap_or("").to_owned();
            let is_error = entry.get("isError").and_then(Value::as_bool).unwrap_or(false);
            if tool_call_id.is_empty() {
                return None;
            }
            Some(Message::ToolResult(ToolResultMessage {
                tool_call_id,
                tool_name,
                content: vec![Content::text(content)],
                details: None,
                is_error,
                timestamp: ts,
            }))
        }
        _ => None,
    }
}

#[derive(Clone)]
struct DurableBotSkill {
    tool_name: String,
    label: String,
    description: String,
    instructions: String,
    path: PathBuf,
}

struct DurableBotToolExecutor {
    bot_id: String,
    agent_dir: PathBuf,
    env: EnvSnapshot,
    clock: Arc<dyn aiden_core::Clock>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingBotApproval>>>,
    signals: CliBotSignals,
    session_event_tx: tokio::sync::broadcast::Sender<(String, Value)>,
    session_path: PathBuf,
    pauses: Arc<BotPauseStore>,
    memory_file: PathBuf,
    admitted_specs: Vec<ToolSpec>,
    admitted_mcp: Vec<(McpAgentToolHandle, BotRuntimeMcpToolAuthority)>,
    admitted_skills: Vec<DurableBotSkill>,
    web_search_tool: Option<ToolSpec>,
    vision_grant: Option<(String, String)>,
    subagent_tool: Option<Arc<BotSubagentTool>>,
    attachments: Vec<Value>,
    approval_required_all_writes: bool,
    approval_required_shell: bool,
    approval_tools: HashSet<String>,
    admission: BotToolAdmissionPort,
}

impl DurableBotToolExecutor {
    fn emit_session_status(&self, status: &str, pending_approval: Option<Value>) {
        if let Ok(Some(mut doc)) = read_json::<Value>(&self.session_path)
            && let Some(obj) = doc.as_object_mut()
        {
            obj.insert("status".to_owned(), Value::String(status.to_owned()));
            match pending_approval {
                Some(pa) => {
                    obj.insert("pendingApproval".to_owned(), pa);
                }
                None => {
                    obj.remove("pendingApproval");
                }
            }
            let _ignored = atomic_json(&self.session_path, &doc);
            let paused = self.pauses.get(&self.bot_id).ok().flatten();
            let state = if paused.is_some() { "unavailable".to_owned() } else { status.to_owned() };
            if let Some(o) = doc.as_object_mut() {
                o.insert("state".to_owned(), Value::String(state));
            }
            let _ignored = self.session_event_tx.send((self.bot_id.clone(), doc));
        }
    }

    fn requires_approval(&self, tool_name: &str, is_mcp: bool) -> bool {
        if is_mcp {
            return true;
        }
        if self.approval_tools.contains(tool_name) {
            return true;
        }
        match tool_name {
            "write_file" | "edit_file" => self.approval_required_all_writes,
            "run_command" => self.approval_required_shell,
            _ => false,
        }
    }

    async fn request_approval(
        &self,
        tool_name: &str,
        label: Option<&str>,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        let wait_id = format!("wait_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..16]);
        let summary = match label {
            Some(lbl) => format!("Allow {lbl}?"),
            None => daemon_approval_summary(tool_name, args),
        };
        let created_at = self.clock.now_ms();
        let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
        {
            let mut map = self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner);
            map.insert(
                wait_id.clone(),
                PendingBotApproval {
                    wait_id: wait_id.clone(),
                    bot_id: self.bot_id.clone(),
                    summary: summary.clone(),
                    created_at,
                    responder: Arc::new(Mutex::new(Some(tx))),
                },
            );
        }
        self.signals.set_needs_you(&self.bot_id, true).await;
        self.emit_session_status(
            "waiting_approval",
            Some(json!({ "waitId": wait_id, "summary": summary, "createdAt": created_at })),
        );

        let decision = tokio::select! {
            () = cancel.cancelled() => {
                self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner).remove(&wait_id);
                self.signals.set_needs_you(&self.bot_id, false).await;
                self.emit_session_status("running", None);
                return Err("Bot turn interrupted while waiting for approval.".to_owned());
            }
            res = rx => res.unwrap_or(false),
        };
        self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner).remove(&wait_id);
        self.signals.set_needs_you(&self.bot_id, false).await;
        self.emit_session_status("running", None);
        Ok(decision)
    }

    async fn execute_tool(
        &self,
        call_id: &str,
        name: &str,
        args: &Value,
        from_codemode: bool,
        cancel: &CancellationToken,
    ) -> Result<(String, bool), String> {
        if from_codemode {
            bot_script_may_call(name)?;
        }
        (self.admission.revalidate_before_effect)()?;

        // Built-in Bot memory tools (safe, always available to durable Bots).
        if name == "bot_memory" {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("view");
            return match action {
                "view" => Ok((fs::read_to_string(&self.memory_file).unwrap_or_default(), false)),
                "write" => {
                    let content = args.get("content").and_then(Value::as_str).unwrap_or("");
                    if matches!(
                        aiden_bots::memory::scan_memory_text(content),
                        aiden_bots::memory::MemoryScanResult::Blocked(_)
                    ) {
                        return Ok((aiden_bots::memory::BOT_MEMORY_BLOCKED_MESSAGE.to_owned(), true));
                    }
                    if let Some(parent) = self.memory_file.parent() {
                        ensure_private_dir_0700(parent)?;
                    }
                    fs::write(&self.memory_file, content).map_err(|e| e.to_string())?;
                    #[cfg(unix)]
                    {
                        let _ignored = fs::set_permissions(&self.memory_file, fs::Permissions::from_mode(0o600));
                    }
                    Ok(("Bot memory updated.".to_owned(), false))
                }
                _ => Ok(("Unsupported bot_memory action.".to_owned(), true)),
            };
        }
        if name == "bot_recall" {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
            let raw = fs::read_to_string(&self.memory_file).unwrap_or_default();
            let matched: Vec<&str> =
                raw.lines().filter(|line| query.is_empty() || line.to_ascii_lowercase().contains(&query)).collect();
            return Ok((matched.join("\n"), false));
        }

        // Granted file / shell tools (wrapped via `protect_admitted_bot_tool`).
        if let Some(spec) = self.admitted_specs.iter().find(|s| s.name == name) {
            if self.requires_approval(name, false) {
                let approved = self.request_approval(name, None, args, cancel).await?;
                if !approved {
                    return Ok(("The person declined this action.".to_owned(), true));
                }
                (self.admission.revalidate_before_effect)()?;
            }
            return match execute_spec_tool_protected(spec, &self.admission, call_id, args, cancel).await {
                Ok(text) => Ok((text, false)),
                Err(err) => Ok((format!("Error: {err}"), true)),
            };
        }

        // Granted web_search tool.
        if let Some(ref ws_tool) = self.web_search_tool
            && ws_tool.name == name
        {
            return match execute_spec_tool_protected(ws_tool, &self.admission, call_id, args, cancel).await {
                Ok(text) => Ok((text, false)),
                Err(err) => Ok((format!("Error: {err}"), true)),
            };
        }

        // Granted schema-fenced MCP tools (always approval-gated + re-verified against stored grant facts).
        if let Some((handle, stored_facts)) = self.admitted_mcp.iter().find(|(h, _)| h.name == name) {
            let live_desc = handle.live_remote_descriptor().await.unwrap_or(None);
            if !bot_mcp_live_tool_matches_grant(stored_facts, Some(&handle.remote_descriptor))
                || !bot_mcp_live_tool_matches_grant(stored_facts, live_desc.as_ref())
            {
                return Ok(("Error: The connection tool changed before invocation.".to_owned(), true));
            }
            if self.requires_approval(name, true) {
                let approved = self.request_approval(name, Some(&handle.label), args, cancel).await?;
                if !approved {
                    return Ok(("The person declined this action.".to_owned(), true));
                }
                (self.admission.revalidate_before_effect)()?;
                let post_approval_desc = handle.live_remote_descriptor().await.unwrap_or(None);
                if !bot_mcp_live_tool_matches_grant(stored_facts, post_approval_desc.as_ref()) {
                    return Ok(("Error: The connection tool changed before invocation.".to_owned(), true));
                }
            }
            return match handle.execute(call_id, args.clone()).await {
                Ok(v) => Ok((v.to_string(), false)),
                Err(err) => Ok((format!("Error: {err}"), true)),
            };
        }

        // Granted skills (re-verified on disk before returning instructions).
        if let Some(skill) = self.admitted_skills.iter().find(|s| s.tool_name == name) {
            let live_disk =
                fs::read_to_string(&skill.path).map_err(|_| "Bot skill is no longer available.".to_owned())?;
            if !live_disk.contains(&skill.instructions) && live_disk != skill.instructions {
                return Ok(("Error: Bot skill changed before invocation.".to_owned(), true));
            }
            return Ok((skill.instructions.clone(), false));
        }

        // Granted vision analysis tool (dispatches through `CliModelRuntime` + records usage).
        if name == "analyze_image"
            && let Some((ref vp, ref vm)) = self.vision_grant
        {
            let prompt = args.get("prompt").and_then(Value::as_str).unwrap_or("Describe this image.");
            let idx = args.get("attachmentIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
            let Some(att) = self.attachments.get(idx) else {
                return Ok(("Error: No image attachment found at the requested index.".to_owned(), true));
            };
            let Some(data) = att.get("data").and_then(Value::as_str) else {
                return Ok(("Error: Attachment has no image data.".to_owned(), true));
            };
            let mime = att.get("mimeType").and_then(Value::as_str).unwrap_or("image/png").to_owned();
            let runtime = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone())?;
            runtime.bind_authority(Arc::clone(&self.admission.revalidate_before_effect));
            let resolved = runtime.resolve_runtime_for_provider_or_custom(vp, vm)?;
            let context = Context {
                system_prompt: Some("Analyze the attached image carefully and concisely.".to_owned()),
                messages: vec![Message::User(UserMessage {
                    content: MessageContent::Blocks(vec![
                        Content::text(prompt.to_owned()),
                        Content::Image(ImageContent { data: data.to_owned(), mime_type: mime }),
                    ]),
                    timestamp: self.clock.now_ms() as f64,
                })],
                tools: None,
            };
            let opts = SimpleStreamOptions { api_key: resolved.api_key.clone(), ..SimpleStreamOptions::default() };
            let abort = AbortHandle::new();
            let abort_c = abort.clone();
            let cancel_c = cancel.clone();
            let w = tokio::spawn(async move {
                cancel_c.cancelled().await;
                abort_c.abort();
            });
            let msg = tokio::task::spawn_blocking(move || resolved.stream_simple(&context, &opts, abort, None, None))
                .await
                .map_err(|e| e.to_string())??;
            w.abort();
            let dir = self.agent_dir.clone();
            let produced = vec![msg.clone()];
            let _ignored = tokio::task::spawn_blocking(move || record_usages(&dir, "chat", &produced)).await;
            let text: String = msg
                .content
                .iter()
                .filter_map(|c| match c {
                    Content::Text(tb) => Some(tb.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Ok((text, false));
        }

        // Granted live Bot subagents tool (sharing one 60-minute clock across the turn!).
        if name == "subagents"
            && let Some(ref subagent) = self.subagent_tool
        {
            let task = args
                .get("prompt")
                .or_else(|| args.get("task"))
                .and_then(Value::as_str)
                .unwrap_or("Investigate the workspace.");
            let res = subagent.invoke(task, Vec::new(), cancel.clone()).await?;
            let text = if !res.summary.is_empty() {
                res.summary
            } else {
                res.warning.unwrap_or_else(|| "Helper completed.".to_owned())
            };
            return Ok((text, matches!(res.status, SubagentTaskStatus::Failed)));
        }

        Ok((format!("Error: Tool {name} is not granted to this Bot."), true))
    }
}

struct McpCodemodeDeclTool {
    name: String,
    label: String,
    description: String,
    parameters: aiden_json::Value,
}

impl AgentTool for McpCodemodeDeclTool {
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

    fn codemode(&self) -> Option<bool> {
        Some(true)
    }

    fn execute<'a, 'b, 'c>(
        &'a self,
        _tool_call_id: &'b str,
        _arguments: aiden_json::Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<AgentToolResult, ToolFailure>> + Send + 'c>>
    where
        'a: 'c,
        'b: 'c,
        Self: 'c,
    {
        let name = self.name.clone();
        Box::pin(async move { Err(ToolFailure(format!("Tool '{name}' runs through codemode host."))) })
    }
}

struct DurableBotCodemodeHost {
    executor: Arc<DurableBotToolExecutor>,
    cancel: CancellationToken,
}

impl PiCodemodeHost for DurableBotCodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        let mut out: Vec<Arc<dyn AgentTool>> = Vec::new();
        for spec in &self.executor.admitted_specs {
            if bot_script_may_call(&spec.name).is_ok() {
                out.push(Arc::new(SpecTool(spec.clone())));
            }
        }
        if let Some(ref ws) = self.executor.web_search_tool
            && bot_script_may_call(&ws.name).is_ok()
        {
            out.push(Arc::new(SpecTool(ws.clone())));
        }
        for (handle, _) in &self.executor.admitted_mcp {
            if bot_script_may_call(&handle.name).is_ok() {
                out.push(Arc::new(McpCodemodeDeclTool {
                    name: handle.name.clone(),
                    label: handle.label.clone(),
                    description: handle.remote_descriptor.description.clone().unwrap_or_else(|| handle.label.clone()),
                    parameters: serde_to_aiden_json(&handle.parameters),
                }));
            }
        }
        out
    }

    fn execute_tool(
        &self,
        parent_tool_call_id: String,
        name: String,
        args: aiden_json::Value,
        signal: CancelSignal,
    ) -> CodemodeExecuteFuture {
        let executor = Arc::clone(&self.executor);
        let turn_cancel = self.cancel.child_token();
        Box::pin(async move {
            let sig_watch = {
                let c = turn_cancel.clone();
                tokio::spawn(async move {
                    signal.cancelled().await;
                    c.cancel();
                })
            };
            let args_serde = aiden_json_to_serde(&args);
            let outcome =
                match executor.execute_tool(&parent_tool_call_id, &name, &args_serde, true, &turn_cancel).await {
                    Ok((text, is_error)) => CodemodeToolOutcome {
                        result: AgentToolResult {
                            content: vec![Content::text(text)],
                            is_error: is_error.then_some(true),
                            ..AgentToolResult::default()
                        },
                        is_error,
                    },
                    Err(err) => CodemodeToolOutcome {
                        result: AgentToolResult {
                            content: vec![Content::text(err)],
                            is_error: Some(true),
                            ..AgentToolResult::default()
                        },
                        is_error: true,
                    },
                };
            sig_watch.abort();
            outcome
        })
    }
}

fn sanitize_bot_capability_public_text(raw: &str, max_chars: usize, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            let cp = ch as u32;
            if cp <= 0x1f
                || (0x7f..=0x9f).contains(&cp)
                || (0x202a..=0x202e).contains(&cp)
                || (0x2066..=0x2069).contains(&cp)
            {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed.chars().take(max_chars).collect();
    let trimmed = truncated.trim();
    let unsafe_like = trimmed.contains("://")
        || trimmed.contains("~/")
        || trimmed.contains("/Users/")
        || trimmed.contains("/Volumes/")
        || trimmed.contains("/private/")
        || trimmed.contains("/var/")
        || trimmed.contains("/tmp/")
        || trimmed.contains("/home/")
        || trimmed.contains("/etc/")
        || trimmed.contains("-----BEGIN ")
        || trimmed.to_ascii_lowercase().contains("bearer ")
        || trimmed.to_ascii_lowercase().contains("api_key")
        || trimmed.to_ascii_lowercase().contains("access_token")
        || trimmed.to_ascii_lowercase().contains("refresh_token")
        || trimmed.to_ascii_lowercase().contains("password:")
        || trimmed.to_ascii_lowercase().contains("password=");
    if trimmed.is_empty() || unsafe_like { fallback.to_owned() } else { trimmed.to_owned() }
}

fn read_live_approved_roots_from_disk(agent_dir: &Path) -> Vec<Value> {
    let remote_file = agent_dir.join("remote.json");
    let Ok(Some(doc)) = read_json::<Value>(&remote_file) else {
        return Vec::new();
    };
    doc.get("approvedRoots").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn approved_root_scope_fingerprint(root: &Value, live_identity: Option<&PinnedWorkspaceRootIdentity>) -> String {
    let device = root
        .get("device")
        .cloned()
        .filter(|v| !v.is_null())
        .or_else(|| live_identity.map(|id| Value::String(id.device.clone())))
        .unwrap_or(Value::Null);
    let inode = root
        .get("inode")
        .cloned()
        .filter(|v| !v.is_null())
        .or_else(|| live_identity.map(|id| Value::String(id.inode.clone())))
        .unwrap_or(Value::Null);
    let policy_revision = root.get("policyRevision").cloned().unwrap_or(Value::Null);
    bot_capability_facts_fingerprint(&json!({
        "device": device,
        "inode": inode,
        "policyRevision": policy_revision,
    }))
}

/// Live production CLI Bots service backing both `aiden serve` and Remote/CLI commands.
pub struct CliBots {
    agent_dir: PathBuf,
    env: EnvSnapshot,
    /// Real `aiden-bots` application service.
    pub application: BotApplicationService,
    bot_store: Arc<BotStore>,
    /// Real `aiden-bots` protected capability store.
    pub capability_store: Arc<BotCapabilityStore>,
    managed_workspace: Arc<aiden_bots::managed_workspace::BotManagedWorkspaceCore>,
    pauses: Arc<BotPauseStore>,
    spending: CliBotSpending,
    avatars: CliBotAvatars,
    fence: LegacyBotChatFence,
    signals: CliBotSignals,
    clock: Arc<dyn aiden_core::Clock>,
    durable_latched: Arc<AtomicBool>,
    inventory_leases: Arc<BotRuntimeInventoryLeaseRegistry>,
    daemon_chats: Arc<DaemonChats>,
    chat_store: Arc<ChatStore>,
    active_durable_turns: Arc<tokio::sync::Mutex<HashMap<String, ActiveDurableTurn>>>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingBotApproval>>>,
    session_event_tx: tokio::sync::broadcast::Sender<(String, Value)>,
    device_sse_cancels: Arc<Mutex<HashMap<String, Vec<CancellationToken>>>>,
    initialized: OnceCell<()>,
}

impl CliBots {
    /// Creates a new live [`CliBots`] service rooted at `agent_dir` using the system clock.
    pub fn create(agent_dir: &Path, daemon_chats: Arc<DaemonChats>, env: &EnvSnapshot) -> Result<Self, String> {
        Self::create_with_clock(agent_dir, daemon_chats, env, Arc::new(SystemClock::new()))
    }

    /// Creates a new live [`CliBots`] service with an explicit [`aiden_core::Clock`].
    pub fn create_with_clock(
        agent_dir: &Path,
        daemon_chats: Arc<DaemonChats>,
        env: &EnvSnapshot,
        clock: Arc<dyn aiden_core::Clock>,
    ) -> Result<Self, String> {
        let chat_store = Arc::clone(&daemon_chats.chat_store);
        let bot_service_dir = agent_dir.join("bot-service");
        ensure_private_dir_0700(&bot_service_dir)?;
        ensure_private_dir_0700(&agent_dir.join("bots"))?;
        ensure_private_dir_0700(&agent_dir.join("authority"))?;

        let bot_store_dir = bot_service_dir.clone();
        let clock_for_store = Arc::clone(&clock);
        let bot_store = Arc::new(BotStore::new(
            BotStoreOptions::new(move || bot_store_dir.clone()).with_now(move || clock_for_store.now_ms()),
        ));
        let key_store = Arc::new(BotCapabilityOpaqueKeyStore::at(bot_service_dir.clone()));

        let bot_store_for_inspect = Arc::clone(&bot_store);
        let chat_store_for_inspect = Arc::clone(&chat_store);
        let bot_dir_for_checkpoint = bot_service_dir.clone();
        let checkpoint = create_bot_capability_state_checkpoint(BotCapabilityStateCheckpointOptions {
            root: Arc::new(move || Ok(bot_dir_for_checkpoint.clone())),
            key_store: BotCapabilityOpaqueKeyStore::at(bot_service_dir.clone()),
            anchor: Arc::new(CliBotRollbackAnchor::new(agent_dir)),
            bootstrap_marker: Arc::new(CliBotBootstrapMarker::new(agent_dir)),
            inspect_initial_bootstrap: Arc::new(move || {
                let Ok(bot_ids) = bot_store_for_inspect.stored_ids() else {
                    return BotCapabilityInitialBootstrapDisposition::Deny;
                };
                let Ok(chats) = chat_store_for_inspect.list(None) else {
                    return BotCapabilityInitialBootstrapDisposition::Deny;
                };
                let bot_chats: Vec<String> = chats
                    .iter()
                    .filter_map(|c| c.get("botId").and_then(aiden_json::Value::as_str).map(str::to_owned))
                    .collect();
                if bot_ids.is_empty() && bot_chats.is_empty() {
                    return BotCapabilityInitialBootstrapDisposition::Clean;
                }
                if bot_chats.iter().all(|bid| bot_ids.contains(bid)) {
                    BotCapabilityInitialBootstrapDisposition::Legacy
                } else {
                    BotCapabilityInitialBootstrapDisposition::Deny
                }
            }),
            before_head_write: None,
            after_head_write: None,
        });

        let bot_dir_for_cap = bot_service_dir.clone();
        let capability_store = Arc::new(BotCapabilityStore::new(
            BotCapabilityStoreOptions::new(move || bot_dir_for_cap.clone()).with_checkpoint(checkpoint),
        ));

        let bot_dir_for_ws = bot_service_dir.clone();
        let managed_workspace = Arc::new(create_bot_managed_workspace_service(
            FileBotManagedWorkspaceStorageOptions {
                root: Box::new(move || bot_dir_for_ws.clone()),
                sync_directory: None,
            },
            None,
            None,
        ));
        let bot_dir_for_journal = bot_service_dir.clone();
        let lifecycle_journal = Arc::new(create_bot_lifecycle_journal(FileBotLifecycleJournalOptions {
            root: Box::new(move || bot_dir_for_journal.clone()),
            now: Some(Box::new(|| SystemClock::new().now_ms())),
            on_durability_warning: None,
            sync_directory: None,
        }));
        let mutation_gate = BotMutationGate::new();
        let inventory_leases = Arc::new(BotRuntimeInventoryLeaseRegistry::new());
        let incarnations = Arc::new(create_bot_capability_incarnation_store(Arc::new(StoreIncarnationAdapter(
            Arc::clone(&capability_store),
        ))));

        let clock = Arc::new(SystemClock::new());
        let mcp_json_path = agent_dir.join("aiden-mcp.json");
        let mcp_manager = Arc::new(
            McpManager::new(
                {
                    let p = mcp_json_path.clone();
                    Arc::new(move || load_cli_mcp_servers_for_pool(&p))
                },
                agent_dir.join("mcp-stdio-approvals.json"),
                env.clone(),
                Arc::clone(&clock) as Arc<dyn aiden_core::Clock>,
            )
            .with_cli_config_launches(),
        );
        let mcp_scope_cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions {
            now: {
                let c = Arc::clone(&clock);
                Arc::new(move || c.now_ms())
            },
            generation: {
                let leases = Arc::clone(&inventory_leases);
                Arc::new(move || leases.revision())
            },
            ..BotMcpScopeCacheOptions::default()
        });

        let key_store_for_ports = Arc::clone(&key_store);
        let cap_for_notice = Arc::clone(&capability_store);
        let providers_dir = agent_dir.to_path_buf();
        let providers_env = env.clone();
        let key_store_for_sig = Arc::clone(&key_store);
        let mcp_json_for_list = mcp_json_path.clone();
        let mcp_json_for_scopes = mcp_json_path;
        let mcp_key_store = Arc::clone(&key_store);
        let mcp_incarnations = Arc::clone(&incarnations);
        let mcp_mgr_for_scopes = Arc::clone(&mcp_manager);
        let skills_key_store = Arc::clone(&key_store);
        let skills_managed_ws = Arc::clone(&managed_workspace);
        let skills_agent_dir = agent_dir.to_path_buf();
        let skills_home_dir = aiden_profile::home_dir(env).unwrap_or_else(|| agent_dir.to_path_buf());
        let rt_handle = tokio::runtime::Handle::current();
        let roots_dir = agent_dir.to_path_buf();
        let web_search_file = agent_dir.join("web-search.json");
        let web_search_env: Vec<(String, String)> = env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();

        let inv_ports = create_bot_capability_inventory_ports(BotCapabilityInventoryPortDeps {
            load_opaque_selection_key: Some(Arc::new(move || {
                key_store_for_ports.load().map_err(|e| CapabilityError::Message(e.to_string()))
            })),
            load_notice_status: Some(Arc::new(move |audience_id: &str| cap_for_notice.notice_status(audience_id))),
            list_providers: Some(Arc::new(move || {
                let mut out = load_cli_bot_providers(&providers_dir);
                let mut seen: HashSet<String> = out.iter().map(|p| p.id.clone()).collect();
                if let Ok(rt) = CliModelRuntime::open_with_env(&providers_dir, providers_env.clone()) {
                    for p in rt.list_available_providers() {
                        if seen.insert(p.id.clone()) && !p.models.is_empty() {
                            out.push(ProviderConfig {
                                id: p.id,
                                label: p.label,
                                kind: p.kind,
                                deployment: p.deployment,
                                base_url: p.base_url,
                                models: p.models,
                                model_metadata: HashMap::new(),
                                needs_key: Some(p.needs_key),
                                has_key: Some(p.has_key),
                                is_builtin: p.is_builtin,
                            });
                        }
                    }
                }
                Ok(out)
            })),
            provider_credential_signature: Some(Arc::new(move |provider, _signal| {
                let key = key_store_for_sig.load().map_err(|e| CapabilityError::Message(e.to_string()))?;
                let mut hasher = Sha256::new();
                hasher.update(&key);
                hasher.update(provider.id.as_bytes());
                if !provider.base_url.is_empty() {
                    hasher.update(provider.base_url.as_bytes());
                }
                let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
                Ok(Some(digest))
            })),
            list_mcp_servers: Some(Arc::new(move || Ok(load_cli_mcp_servers_for_pool(&mcp_json_for_list)))),
            inspect_mcp_scopes: Some(Arc::new(move |signal| {
                let servers_path = mcp_json_for_scopes.clone();
                let key_store = Arc::clone(&mcp_key_store);
                let incarnations = Arc::clone(&mcp_incarnations);
                let mcp_mgr = Arc::clone(&mcp_mgr_for_scopes);
                let deps = BotMcpInventoryDeps {
                    list_servers: Arc::new(move || Ok(load_cli_mcp_servers_for_pool(&servers_path))),
                    credential_signature: Arc::new(move |server, _sig| {
                        let key = key_store.load().map_err(|e| e.to_string())?;
                        let mut hasher = Sha256::new();
                        hasher.update(&key);
                        hasher.update(server.id.as_bytes());
                        if let Some(url) = &server.url {
                            hasher.update(url.as_bytes());
                        }
                        if let Some(cmd) = &server.command {
                            hasher.update(cmd.as_bytes());
                        }
                        for a in &server.args {
                            hasher.update(a.as_bytes());
                        }
                        for (k, v) in &server.headers {
                            hasher.update(k.as_bytes());
                            hasher.update(v.as_bytes());
                        }
                        for (k, v) in &server.env {
                            hasher.update(k.as_bytes());
                            hasher.update(v.as_bytes());
                        }
                        Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
                    }),
                    inspect_tools: Arc::new(move |server, sig| {
                        if sig.aborted() {
                            return Err(sig.reason());
                        }
                        let turn = mcp_mgr.turn_tools(Some(std::slice::from_ref(&server.id)), None, false);
                        let tools: Vec<BotMcpRemoteTool> = turn
                            .metadata
                            .into_iter()
                            .filter_map(|meta| {
                                let desc = meta.descriptor?;
                                Some(BotMcpRemoteTool {
                                    name: desc.name,
                                    description: desc.description,
                                    input_schema: desc.input_schema,
                                    output_schema: desc.output_schema,
                                    annotations: desc.annotations,
                                    execution: desc.execution,
                                })
                            })
                            .collect();
                        if tools.is_empty() {
                            let status = mcp_mgr.status(&server.id);
                            if !status.connected {
                                return Err(status
                                    .error
                                    .unwrap_or_else(|| format!("MCP server '{}' is not connected.", server.id)));
                            }
                        }
                        Ok(tools)
                    }),
                    reconcile_incarnations: Arc::new(move |entries| {
                        let inputs: Vec<BotCapabilityIncarnationInput> = entries
                            .iter()
                            .map(|(source_id, sig)| BotCapabilityIncarnationInput {
                                source_id: source_id.clone(),
                                credential_signature: sig.clone(),
                            })
                            .collect();
                        let rows = incarnations
                            .reconcile_namespace(BotCapabilityIncarnationNamespace::Mcp, &inputs, None)
                            .map_err(|e| e.to_string())?;
                        Ok(rows
                            .into_iter()
                            .map(|r| BotMcpIncarnationRow {
                                source_id: r.source_id,
                                resource_incarnation: r.resource_incarnation,
                                credential_incarnation: r.credential_incarnation,
                            })
                            .collect())
                    }),
                    deadline_ms: None,
                    scope_cache: Some(mcp_scope_cache.clone()),
                    report_failure: None,
                };
                resolve_bot_mcp_inventory(signal, &deps).map_err(CapabilityError::Message)
            })),
            list_skills: Some(Arc::new(move |target| {
                let key_store = Arc::clone(&skills_key_store);
                let managed_ws = Arc::clone(&skills_managed_ws);
                let agent_dir = skills_agent_dir.clone();
                let home_dir = skills_home_dir.clone();
                let rt = rt_handle.clone();
                let target_bot = target.map(str::to_owned);
                let load_bot_home_path = target_bot.clone().map(|bot_id| {
                    let ws = Arc::clone(&managed_ws);
                    Box::new(move || ws.resolve(&bot_id).map(|r| r.home_path).map_err(|e| e.to_string()))
                        as Box<dyn Fn() -> Result<String, String> + Send + Sync>
                });
                let deps = BotSkillInventoryDeps {
                    is_enabled: None,
                    load_identity_key: Box::new(move || key_store.load().map_err(|e| e.to_string())),
                    list_configured: Box::new(|| Ok(Vec::new())),
                    bot_id: target_bot,
                    load_bot_home_path,
                    discover: Box::new(move |workspace| {
                        let items = tokio::task::block_in_place(|| {
                            rt.block_on(aiden_skills::discover_skill_candidates_in(
                                workspace.map(Path::new),
                                &home_dir,
                                &agent_dir,
                                &aiden_skills::NoSkillDiscoveryHooks,
                            ))
                        });
                        let want_workspace = workspace.is_some();
                        let mut found = Vec::new();
                        for skill in items {
                            let is_ws = skill.source == aiden_skills::SkillSource::Workspace;
                            if is_ws != want_workspace {
                                continue;
                            }
                            found.push(DiscoveredSkillInput {
                                id: skill.path.clone(),
                                name: skill.name,
                                description: skill.description,
                                instructions: skill.instructions,
                                source: if want_workspace { "workspace".to_owned() } else { "global".to_owned() },
                                path: skill.path,
                                model_invocable: skill.model_invocable,
                                user_invocable: skill.user_invocable,
                            });
                        }
                        Ok(found)
                    }),
                    is_home_skill_approved: None,
                    on_unapproved_home_skills: None,
                };
                resolve_bot_capability_skills(&deps)
                    .map(|rows| {
                        rows.into_iter()
                            .map(|s| aiden_bots::capability::inventory_support::BotResolvedSkill {
                                source_id: s.source_id,
                                label: sanitize_bot_capability_public_text(&s.label, 80, "skill"),
                                description: sanitize_bot_capability_public_text(&s.description, 240, ""),
                                instructions: s.instructions,
                                available: s.available,
                                incarnation_partition: Some(s.incarnation_partition),
                            })
                            .collect()
                    })
                    .map_err(CapabilityError::Message)
            })),
            // Live per-request read from `<agentDir>/remote.json` (never a stale startup snapshot).
            list_approved_locations: Some(Arc::new(move || {
                let roots = read_live_approved_roots_from_disk(&roots_dir);
                Ok(roots
                    .into_iter()
                    .filter_map(|root| {
                        let source_id = root.get("id").and_then(Value::as_str)?.to_owned();
                        let label = root.get("label").and_then(Value::as_str).unwrap_or(&source_id).to_owned();
                        let device = root.get("device").cloned().unwrap_or(Value::Null);
                        let inode = root.get("inode").cloned().unwrap_or(Value::Null);
                        let policy_revision = root.get("policyRevision").cloned().unwrap_or(Value::Null);
                        Some(BotApprovedLocationInput {
                            source_id,
                            label,
                            description: None,
                            available: true,
                            scope_fingerprint: bot_capability_facts_fingerprint(&json!({
                                "device": device,
                                "inode": inode,
                                "policyRevision": policy_revision,
                            })),
                        })
                    })
                    .collect())
            })),
            incarnations: Some(incarnations),
            get_settings: Some(Arc::new(|| Ok(BotAppSettings::default()))),
            web_search_availability: Some(Arc::new(move || {
                Ok(serve_web_search_tool(&web_search_file, &web_search_env).is_some())
            })),
            subagents_available: Some(Arc::new(|| true)),
            ..BotCapabilityInventoryPortDeps::default()
        });

        let leases_for_snap = Arc::clone(&inventory_leases);
        let catalog_main = Arc::new(BotCapabilityCatalogMainService::new(
            Arc::new(inv_ports),
            BotCatalogMainHooks {
                on_runtime_snapshot: Some(Arc::new(move |bot_id, snapshot| {
                    let scope = bot_id.map_or_else(|| "global".to_owned(), |id| format!("bot:{id}"));
                    leases_for_snap.publish_fingerprint(&scope, &snapshot.catalog.revision);
                })),
                ..BotCatalogMainHooks::default()
            },
        ));
        let catalog = CliBotCatalogAdapter { service: catalog_main };

        let application = BotApplicationService::new(BotApplicationDeps {
            bot_store: Arc::new(BotStoreAdapter::new(Arc::clone(&bot_store))),
            chat_store: Arc::new(ChatStoreAdapter::new(Arc::clone(&chat_store))),
            capability_store: Arc::new(BotCapabilityStoreAppPort::new(Arc::clone(&capability_store))),
            catalog: Arc::new(catalog),
            managed_workspace: Arc::new(ManagedWorkspaceAdapter::new(Arc::clone(&managed_workspace))),
            lifecycle_journal: Arc::new(LifecycleJournalAdapter::new(lifecycle_journal)),
            migration_seal: Arc::new(FileMigrationSealAdapter::new(agent_dir)),
            mutation_gate,
            inventory_leases: None,
            approved_folders: None,
            model_thinking_levels: None,
            delete_chat_with_effects: None,
            delete_bot_photo: None,
            forget_bot_approval_rules: None,
            delete_bot_browser_profile: None,
            legacy_transcript_wipe: None,
            assert_chat_deletion_allowed: None,
            known_preset_ids: HashSet::new(),
            capture_analytics_reporter: None,
            mint_bot_id: None,
            mint_chat_id: None,
            mint_operation_id: None,
        });
        let pauses_dir = bot_service_dir;
        let clock_for_pause = Arc::clone(&clock);
        let pauses = Arc::new(BotPauseStore::new(
            BotPauseStoreOptions::new(move || pauses_dir.clone()).with_now(move || clock_for_pause.now_ms()),
        ));
        let spending = CliBotSpending::new(agent_dir);
        let avatars = CliBotAvatars::new(agent_dir);
        let initially_durable = matches!(read_durable_bot_marker(agent_dir), Ok(Some(ref s)) if s == "enabled");
        let (session_event_tx, _) = tokio::sync::broadcast::channel(128);

        let this = Self {
            agent_dir: agent_dir.to_path_buf(),
            env: env.clone(),
            application,
            bot_store,
            capability_store,
            managed_workspace,
            pauses,
            spending,
            avatars,
            fence: LegacyBotChatFence::new(),
            signals: CliBotSignals::new(),
            clock,
            durable_latched: Arc::new(AtomicBool::new(initially_durable)),
            inventory_leases,
            daemon_chats,
            chat_store,
            active_durable_turns: Arc::default(),
            pending_approvals: Arc::default(),
            session_event_tx,
            device_sse_cancels: Arc::default(),
            initialized: OnceCell::new(),
        };
        // Ensure independent rollback anchor exists with mode 0600 on startup.
        let _ignored = this.current_anchor();
        Ok(this)
    }

    /// Initializes the underlying `BotApplicationService` and capability store once.
    pub async fn ensure_init(&self) -> Result<(), String> {
        let app = self.application.clone();
        self.initialized
            .get_or_try_init(|| async move {
                tokio::task::spawn_blocking(move || app.initialize())
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())
            })
            .await
            .copied()
    }

    fn notice_file(&self) -> PathBuf {
        self.agent_dir.join("authority").join("bot-notice.json")
    }

    fn anchor_file(&self) -> PathBuf {
        self.agent_dir.join("authority").join("bot-anchor.json")
    }

    fn grants_file(&self) -> PathBuf {
        self.agent_dir.join("authority").join("bot-grants.json")
    }

    fn bot_meta_file(&self) -> PathBuf {
        self.agent_dir.join("bot-service").join("bot-meta.json")
    }

    fn messages_file(&self) -> PathBuf {
        self.agent_dir.join("bots").join("bot-messages.json")
    }

    fn bot_workspace_dir(&self, bot_id: &str) -> PathBuf {
        self.agent_dir.join("bots").join(bot_id).join("workspace")
    }

    fn bot_memory_file(&self, bot_id: &str) -> PathBuf {
        self.agent_dir.join("bots").join(bot_id).join("memory.md")
    }

    fn durable_session_path(&self, bot_id: &str) -> PathBuf {
        self.agent_dir.join("bot-service").join("sessions").join(format!("{bot_id}.json"))
    }

    fn mcp_config_fingerprint(&self) -> String {
        let raw = fs::read(self.agent_dir.join("aiden-mcp.json")).unwrap_or_default();
        let digest = Sha256::digest(&raw);
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Returns whether durable Bot sessions are active (latched once observed enabled).
    pub fn is_durable_active(&self) -> bool {
        if self.durable_latched.load(Ordering::SeqCst) {
            return true;
        }
        if matches!(cli_durable_bot_marker(&self.agent_dir), Ok(Some(ref s)) if s == "enabled") {
            self.durable_latched.store(true, Ordering::SeqCst);
            return true;
        }
        false
    }

    fn is_durable_enabled(&self) -> bool {
        self.is_durable_active()
    }

    /// Fails closed if durable Bot mode is active, switching, or the durable marker is corrupt.
    pub fn assert_legacy_chat_allowed(&self) -> Result<(), String> {
        if self.is_durable_active() || self.fence.is_switching_or_switched() {
            return Err(aiden_remote_server::chats::LEGACY_BOT_TURN_MESSAGE.to_owned());
        }
        match cli_durable_bot_marker(&self.agent_dir) {
            Ok(None) => Ok(()),
            Ok(Some(_)) => Err(aiden_remote_server::chats::LEGACY_BOT_TURN_MESSAGE.to_owned()),
            Err(err) => Err(err),
        }
    }

    /// Returns the shared legacy Bot chat fence.
    pub fn legacy_chat_fence(&self) -> &LegacyBotChatFence {
        &self.fence
    }

    /// Returns the live Bot signals handle.
    pub fn signals(&self) -> &CliBotSignals {
        &self.signals
    }

    /// Returns the Bot spending tracker.
    pub fn spending(&self) -> &CliBotSpending {
        &self.spending
    }

    /// Returns the CLI Remote Bot session capability flags.
    pub fn remote_session_capabilities() -> CliRemoteBotSessionCapabilities {
        CliRemoteBotSessionCapabilities {
            supports_routines: true,
            supports_presets: true,
            supports_memory: true,
            supports_proactive: false,
            supports_attachments: false,
            supports_activity: false,
        }
    }

    /// Returns whether the server owner's one-shot Bot access notice is currently acknowledged.
    pub fn is_notice_acknowledged(&self) -> bool {
        if let Ok(Some(doc)) = read_json::<Value>(&self.notice_file())
            && let Some(ack) = doc.get("acknowledged").and_then(Value::as_bool)
        {
            return ack;
        }
        self.capability_store
            .notice_status(CLI_BOT_OWNER_AUDIENCE_ID)
            .ok()
            .map(|st| {
                let val = st.to_value();
                val.get("acceptedDecision").and_then(Value::as_str) == Some("continue_full")
                    || val.get("requiresAcknowledgement").and_then(Value::as_bool) == Some(false)
            })
            .unwrap_or(false)
    }

    /// Revokes a paired device's Bot notice acknowledgement in protected capability storage.
    pub fn revoke_bot_notice_audience(
        &self,
        device_id: &str,
    ) -> Result<bool, aiden_bots::capability::shared::CapabilityError> {
        self.capability_store.initialize()?;
        self.capability_store.revoke_notice_audience(device_id)
    }

    /// Persists the server owner's Bot access notice acknowledgement (or revocation).
    pub fn acknowledge_notice(&self, acknowledged: bool) -> Result<Value, String> {
        let p = self.notice_file();
        if let Some(parent) = p.parent() {
            ensure_private_dir_0700(parent)?;
        }
        let doc = json!({
            "version": BOT_FULL_ACCESS_NOTICE_VERSION,
            "acknowledged": acknowledged,
            "updatedAt": self.clock.now_ms(),
        });
        atomic_json(&p, &doc)?;
        #[cfg(unix)]
        {
            let _ignored = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
        }
        let _ignored = if acknowledged {
            let ack = json!({ "version": BOT_FULL_ACCESS_NOTICE_VERSION, "decision": "acknowledged" });
            self.capability_store.acknowledge_notice(CLI_BOT_OWNER_AUDIENCE_ID, &ack, None, false).map(|_| ())
        } else {
            self.capability_store.revoke_notice_audience(CLI_BOT_OWNER_AUDIENCE_ID).map(|_| ())
        };
        Ok(doc)
    }

    /// Reads (or initializes to 1) the independent monotonic rollback anchor (`authority/bot-anchor.json`).
    pub fn current_anchor(&self) -> Result<u64, String> {
        let p = self.anchor_file();
        if let Some(parent) = p.parent() {
            ensure_private_dir_0700(parent)?;
        }
        let mut doc = read_json::<Value>(&p)?.unwrap_or_else(|| json!({}));
        if let Some(generation) = doc.get("generation").and_then(Value::as_u64) {
            return Ok(generation);
        }
        if let Some(obj) = doc.as_object_mut() {
            obj.insert("generation".to_owned(), Value::Number(1u64.into()));
            obj.insert("updatedAt".to_owned(), Value::Number(self.clock.now_ms().into()));
        } else {
            doc = json!({ "generation": 1u64, "updatedAt": self.clock.now_ms() });
        }
        atomic_json(&p, &doc)?;
        #[cfg(unix)]
        {
            let _ignored = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
        }
        Ok(1)
    }

    /// Monotonically bumps the rollback anchor generation (`authority/bot-anchor.json` mode `0600`).
    pub fn bump_anchor(&self) -> Result<u64, String> {
        let cur = self.current_anchor()?;
        let next = cur + 1;
        let p = self.anchor_file();
        let mut doc = read_json::<Value>(&p)?.unwrap_or_else(|| json!({}));
        if let Some(obj) = doc.as_object_mut() {
            obj.insert("generation".to_owned(), Value::Number(next.into()));
            obj.insert("updatedAt".to_owned(), Value::Number(self.clock.now_ms().into()));
        } else {
            doc = json!({ "generation": next, "updatedAt": self.clock.now_ms() });
        }
        atomic_json(&p, &doc)?;
        #[cfg(unix)]
        {
            let _ignored = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
        }
        Ok(next)
    }

    /// Reads and verifies `bot_id`'s authority grant (owner notice acknowledged, rollback anchor
    /// valid, and MCP configuration fingerprint unchanged when MCP servers are granted).
    pub fn verify_bot_authority(&self, bot_id: &str) -> Result<Value, String> {
        if !self.is_notice_acknowledged() {
            return Err("Bot access notice must be acknowledged (`aiden bots acknowledge`).".to_owned());
        }
        let current_anchor = self.current_anchor()?;
        let all = read_json::<Value>(&self.grants_file())?.unwrap_or_else(|| json!({}));
        let Some(grant) = all.get(bot_id) else {
            return Ok(json!({ "customTools": [], "folders": [] }));
        };
        if let Some(grant_gen) = grant.get("anchorGeneration").and_then(Value::as_u64)
            && grant_gen > current_anchor
        {
            return Err("Bot authority anchor rollback detected; grants refused.".to_owned());
        }
        if let Some(expected_fp) = grant.get("mcpFingerprint").and_then(Value::as_str)
            && grant.get("mcpServers").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
            && expected_fp != self.mcp_config_fingerprint()
        {
            return Err("MCP configuration changed; Bot authority lease invalidated.".to_owned());
        }
        Ok(grant.clone())
    }

    fn merge_bot_meta(&self, mut bot_val: Value) -> Value {
        let Some(id) = bot_val.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
            return bot_val;
        };
        let meta = read_json::<Value>(&self.bot_meta_file()).ok().flatten().unwrap_or_else(|| json!({}));
        if let (Some(dst), Some(extra)) = (bot_val.as_object_mut(), meta.get(&id).and_then(Value::as_object)) {
            for (k, v) in extra {
                if !dst.contains_key(k) || k == "botMessaging" {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
        bot_val
    }

    /// Reads one Bot definition merged with its CLI metadata.
    pub fn get_bot(&self, bot_id: &str) -> Result<Option<Value>, String> {
        let Some(def) = self.bot_store.get(bot_id).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let mut val = serde_json::to_value(&def).map_err(|e| e.to_string())?;
        // Mirror BotDefinition messaging flags into `botMessaging` if present.
        if let Some(obj) = val.as_object_mut() {
            let receive = def.accepts_bot_messages != Some(false);
            let send = def.messages_other_bots != Some(false);
            obj.entry("botMessaging".to_owned()).or_insert_with(|| json!({ "receive": receive, "send": send }));
        }
        Ok(Some(self.merge_bot_meta(val)))
    }

    /// Lists all Bot definitions merged with CLI metadata.
    pub fn list_bots(&self) -> Result<Vec<Value>, String> {
        let defs = self.bot_store.list().map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(defs.len());
        for def in defs {
            let mut val = serde_json::to_value(&def).map_err(|e| e.to_string())?;
            if let Some(obj) = val.as_object_mut() {
                let receive = def.accepts_bot_messages != Some(false);
                let send = def.messages_other_bots != Some(false);
                obj.entry("botMessaging".to_owned()).or_insert_with(|| json!({ "receive": receive, "send": send }));
            }
            out.push(self.merge_bot_meta(val));
        }
        Ok(out)
    }

    /// Creates a Bot via `BotStore` + CLI metadata + private Bot workspace directory.
    pub async fn create_bot(&self, input: &Value) -> Result<Value, String> {
        let mut normalized = input.clone();
        if let Some(obj) = normalized.as_object_mut() {
            if obj.get("instructions").and_then(Value::as_str).is_none_or(|s| s.trim().is_empty()) {
                obj.insert("instructions".to_owned(), Value::String("Help briefly.".to_owned()));
            }
            if !obj.contains_key("avatar") {
                obj.insert("avatar".to_owned(), json!({ "version": 1, "shape": "wisp", "color": "lilac" }));
            }
            if let Some(bm) = obj.get("botMessaging").and_then(Value::as_object).cloned() {
                if let Some(send) = bm.get("send").and_then(Value::as_bool) {
                    obj.insert("messagesOtherBots".to_owned(), Value::Bool(send));
                }
                if let Some(recv) = bm.get("receive").and_then(Value::as_bool) {
                    obj.insert("acceptsBotMessages".to_owned(), Value::Bool(recv));
                }
            }
        }
        let aj_in = serde_to_aiden_json(&normalized);
        let def = if let Some(explicit_id) = input.get("id").and_then(Value::as_str) {
            self.bot_store.create_value_with_id(explicit_id, &aj_in).map_err(|e| e.to_string())?
        } else {
            self.bot_store.create_value(&aj_in).map_err(|e| e.to_string())?
        };
        if self.managed_workspace.resolve(&def.id).is_err()
            && let Ok(reservation) = self.managed_workspace.reserve(&def.id)
        {
            let _ignored = self.managed_workspace.provision(&def.id, Some(&reservation));
        }
        // Keep `BotCapabilityStore` synchronized with `BotStore` so `GET /bots/{id}` and reopen
        // audits always see a consistent policy (including bound model) for every Bot!
        if self.capability_store.get_bot_policy(&def.id).is_err() {
            let app = self.application.clone();
            let cap = Arc::clone(&self.capability_store);
            let bid = def.id.clone();
            let bound_provider = input
                .get("providerId")
                .or_else(|| input.get("provider"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned);
            let bound_model =
                input.get("model").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(ToOwned::to_owned);
            let create_policy_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let catalog = app.capability_catalog(CLI_BOT_OWNER_AUDIENCE_ID, None).map_err(|e| e.to_string())?;
                let mut full_access = json!({
                    "accessMode": "full",
                    "catalogRevision": catalog.revision,
                    "confirmedForeground": true,
                });
                let model_binding = bound_provider.zip(bound_model).map(|(p, m)| {
                    if let Some(obj) = full_access.as_object_mut() {
                        obj.insert("providerId".to_owned(), Value::String(p.clone()));
                        obj.insert("modelId".to_owned(), Value::String(m.clone()));
                    }
                    let connection_fingerprint =
                        aiden_bots::capability::shared::bot_capability_facts_fingerprint(&json!({ "providerId": p }));
                    let provider_exact_fingerprint = aiden_bots::capability::shared::bot_capability_facts_fingerprint(
                        &json!({ "connectionFingerprint": connection_fingerprint }),
                    );
                    let model_fingerprint = aiden_bots::capability::shared::bot_capability_facts_fingerprint(
                        &json!({ "providerId": p, "modelId": m }),
                    );
                    let model_exact_fingerprint =
                        aiden_bots::capability::shared::bot_capability_facts_fingerprint(&json!({
                            "connectionFingerprint": connection_fingerprint,
                            "modelFingerprint": model_fingerprint,
                        }));
                    aiden_bots::capability::bindings::BoundBotProviderModel {
                        provider_option: aiden_bots::capability::shared::BotCapabilityOption {
                            id: p.clone(),
                            label: p.clone(),
                            description: None,
                            available: true,
                        },
                        model_option: aiden_bots::capability::shared::BotModelOption {
                            id: m.clone(),
                            label: m.clone(),
                            available: true,
                            supports_images: Some(false),
                        },
                        source_provider_id: p.clone(),
                        source_model_id: m.clone(),
                        connection_fingerprint,
                        provider_exact_fingerprint,
                        model_fingerprint,
                        model_exact_fingerprint,
                    }
                });
                cap.create_bot_policy(&aiden_bots::capability::store::StoreCreateBotPolicyInput {
                    bot_id: &bid,
                    catalog: &catalog,
                    access: &full_access,
                    binding: None,
                    model_binding: model_binding.as_ref(),
                    vision_model_binding: None,
                    assert_current: None,
                })
                .map_err(|e| e.to_string())?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
            create_policy_res?;
        }
        let _ignored = ensure_private_dir_0700(&self.bot_workspace_dir(&def.id));

        let mut meta = read_json::<Value>(&self.bot_meta_file())?.unwrap_or_else(|| json!({}));
        let mut extra = Map::new();
        for key in ["providerId", "model", "botMessaging", "customTools", "allowedTools", "accessMode", "workspaceId"] {
            if let Some(v) = input.get(key) {
                extra.insert(key.to_owned(), v.clone());
            }
        }
        if !extra.contains_key("providerId")
            && let Some(p) = input.get("provider")
        {
            extra.insert("providerId".to_owned(), p.clone());
        }
        if let Some(obj) = meta.as_object_mut() {
            obj.insert(def.id.clone(), Value::Object(extra));
        }
        atomic_json(&self.bot_meta_file(), &meta)?;
        if let Some(access) = input.get("access") {
            let _ = self.update_access(&def.id, access).await?;
        }
        self.get_bot(&def.id)?.ok_or_else(|| "Created Bot disappeared.".to_owned())
    }

    /// Updates a Bot via `BotStore` + CLI metadata merge.
    pub async fn update_bot(&self, bot_id: &str, patch: &Value) -> Result<Value, String> {
        let existing =
            self.bot_store.get(bot_id).map_err(|e| e.to_string())?.ok_or_else(|| format!("Bot {bot_id} not found."))?;
        let mut update_obj = serde_json::to_value(&existing).map_err(|e| e.to_string())?;
        if let (Some(dst), Some(src)) = (update_obj.as_object_mut(), patch.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
            if let Some(bm) = src.get("botMessaging").and_then(Value::as_object) {
                if let Some(send) = bm.get("send").and_then(Value::as_bool) {
                    dst.insert("messagesOtherBots".to_owned(), Value::Bool(send));
                }
                if let Some(recv) = bm.get("receive").and_then(Value::as_bool) {
                    dst.insert("acceptsBotMessages".to_owned(), Value::Bool(recv));
                }
            }
            dst.insert("id".to_owned(), Value::String(bot_id.to_owned()));
            if !dst.contains_key("expectedRevision") {
                dst.insert("expectedRevision".to_owned(), Value::String(existing.revision.clone()));
            }
        }
        let _def = self.bot_store.update_value(&serde_to_aiden_json(&update_obj)).map_err(|e| e.to_string())?;
        let mut meta = read_json::<Value>(&self.bot_meta_file())?.unwrap_or_else(|| json!({}));
        let entry = meta
            .as_object_mut()
            .ok_or_else(|| "Invalid bot-meta.json".to_owned())?
            .entry(bot_id.to_owned())
            .or_insert_with(|| json!({}));
        if let Some(eobj) = entry.as_object_mut() {
            for key in ["providerId", "model", "customTools", "allowedTools", "accessMode", "workspaceId"] {
                if let Some(v) = patch.get(key) {
                    eobj.insert(key.to_owned(), v.clone());
                }
            }
            if let Some(bm_patch) = patch.get("botMessaging").and_then(Value::as_object) {
                let cur =
                    eobj.entry("botMessaging".to_owned()).or_insert_with(|| json!({ "receive": true, "send": true }));
                if let Some(cur_obj) = cur.as_object_mut() {
                    if let Some(send) = bm_patch.get("send").and_then(Value::as_bool) {
                        cur_obj.insert("send".to_owned(), Value::Bool(send));
                    }
                    if let Some(receive) = bm_patch.get("receive").and_then(Value::as_bool) {
                        cur_obj.insert("receive".to_owned(), Value::Bool(receive));
                    }
                }
            }
        }
        atomic_json(&self.bot_meta_file(), &meta)?;
        self.get_bot(bot_id)?.ok_or_else(|| format!("Bot {bot_id} not found."))
    }

    /// Updates `bot_id`'s capability grants (folders, approved locations, custom tools, MCP
    /// servers with captured per-tool grant facts, webSearch) and bumps the independent rollback
    /// anchor.
    pub async fn update_access(&self, bot_id: &str, grant: &Value) -> Result<Value, String> {
        let anchor = self.bump_anchor()?;
        let mcp_fp = self.mcp_config_fingerprint();
        let mut stored = grant.clone();

        // Capture exact per-tool MCP grant facts at grant time unless explicitly supplied.
        if stored.get("mcpToolGrants").is_none()
            && let Some(mcp_ids) = stored
                .get("mcpServers")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect::<HashSet<_>>())
            && !mcp_ids.is_empty()
        {
            let custom_allow: HashSet<String> = stored
                .get("customTools")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
                .unwrap_or_default();
            let mcp_pool = CliMcpPool::new(&self.agent_dir);
            let mut per_server = Map::new();
            if let Ok(servers) = mcp_pool.list_servers().await {
                for srv in servers {
                    let sid = srv.get("id").and_then(Value::as_str).unwrap_or("");
                    if !mcp_ids.contains(sid) {
                        continue;
                    }
                    if let Ok(handles) = mcp_pool.agent_tools(&srv).await {
                        let mut server_tools = Map::new();
                        for handle in handles {
                            if !custom_allow.is_empty()
                                && !custom_allow.contains(&handle.name)
                                && !custom_allow.contains(&handle.remote_descriptor.name)
                            {
                                continue;
                            }
                            if let Some(facts) = bot_mcp_live_tool_grant_facts(&handle.remote_descriptor)
                                && let Ok(facts_val) = serde_json::to_value(&facts)
                            {
                                server_tools.insert(handle.remote_descriptor.name.clone(), facts_val);
                            }
                        }
                        if !server_tools.is_empty() {
                            per_server.insert(sid.to_owned(), Value::Object(server_tools));
                        }
                    }
                }
            }
            mcp_pool.close().await;
            if let Some(obj) = stored.as_object_mut() {
                obj.insert("mcpToolGrants".to_owned(), Value::Object(per_server));
            }
        }

        // Capture `scopeFingerprint` (device, inode, policyRevision) for each granted approved location.
        if let Some(approved_arr) = stored.get("approvedLocations").and_then(Value::as_array).cloned()
            && !approved_arr.is_empty()
        {
            let mut fps: Map<String, Value> =
                stored.get("approvedLocationFingerprints").and_then(Value::as_object).cloned().unwrap_or_default();
            let live_roots = read_live_approved_roots_from_disk(&self.agent_dir);
            for item in &approved_arr {
                let (loc_id_opt, explicit_fp) = match item {
                    Value::String(s) => (Some(s.as_str()), None),
                    Value::Object(o) => {
                        (o.get("id").and_then(Value::as_str), o.get("scopeFingerprint").and_then(Value::as_str))
                    }
                    _ => (None, None),
                };
                let Some(loc_id) = loc_id_opt.filter(|s| !s.trim().is_empty()) else {
                    continue;
                };
                if let Some(fp) = explicit_fp {
                    fps.insert(loc_id.to_owned(), Value::String(fp.to_owned()));
                } else if !fps.contains_key(loc_id)
                    && let Some(candidate) =
                        live_roots.iter().find(|r| r.get("id").and_then(Value::as_str) == Some(loc_id))
                {
                    let live_id = candidate
                        .get("path")
                        .and_then(Value::as_str)
                        .and_then(|p| fs::canonicalize(p).ok())
                        .and_then(|c| pin_dir_identity(&c));
                    let fp = approved_root_scope_fingerprint(candidate, live_id.as_ref());
                    fps.insert(loc_id.to_owned(), Value::String(fp));
                }
            }
            if let Some(obj) = stored.as_object_mut() {
                obj.insert("approvedLocationFingerprints".to_owned(), Value::Object(fps));
            }
        }

        if let Some(obj) = stored.as_object_mut() {
            obj.insert("anchorGeneration".to_owned(), Value::Number(anchor.into()));
            obj.insert("mcpFingerprint".to_owned(), Value::String(mcp_fp));
            obj.insert("updatedAt".to_owned(), Value::Number(self.clock.now_ms().into()));
        }
        let mut all = read_json::<Value>(&self.grants_file())?.unwrap_or_else(|| json!({}));
        if let Some(obj) = all.as_object_mut() {
            obj.insert(bot_id.to_owned(), stored.clone());
        }
        atomic_json(&self.grants_file(), &all)?;
        #[cfg(unix)]
        {
            let _ignored = fs::set_permissions(self.grants_file(), fs::Permissions::from_mode(0o600));
        }
        Ok(stored)
    }

    /// Creates a legacy Bot chat under [`LegacyBotChatFence`] (refused once durable Bots are
    /// active or switching).
    pub async fn create_bot_chat(&self, bot_id: &str, input: &Value) -> Result<Value, String> {
        self.assert_legacy_chat_allowed()?;
        let _guard = self.fence.enter_shared().await?;
        let ws_id = input.get("workspaceId").and_then(Value::as_str).unwrap_or("bot-workspace");
        let provider = input.get("providerId").and_then(Value::as_str);
        let model = input.get("model").and_then(Value::as_str);
        let created = self
            .chat_store
            .create(aiden_chats::store::NewChat {
                workspace_id: Some(ws_id.to_owned()),
                bot_id: Some(bot_id.to_owned()),
                provider_id: provider.map(ToOwned::to_owned),
                model: model.map(ToOwned::to_owned),
                ..aiden_chats::store::NewChat::default()
            })
            .map_err(|e| e.to_string())?;
        if let Some(chat_id) = created.get("id").and_then(aiden_json::Value::as_str).map(ToOwned::to_owned)
            && let Ok(policy) = self.capability_store.get_bot_policy(bot_id)
        {
            let app = self.application.clone();
            let cap = Arc::clone(&self.capability_store);
            let bid = bot_id.to_owned();
            let rev = policy.revision;
            let _ignored = tokio::task::spawn_blocking(move || {
                if let Ok(catalog) = app.capability_catalog(CLI_BOT_OWNER_AUDIENCE_ID, None) {
                    let _ignored = cap.create_chat_policy(&aiden_bots::capability::store::StoreCreateChatPolicyInput {
                        chat_id: &chat_id,
                        bot_id: &bid,
                        expected_bot_policy_revision: &rev,
                        catalog: &catalog,
                        custom: None,
                        assert_current: None,
                    });
                }
            })
            .await;
        }
        Ok(aiden_json_to_serde(&aiden_json::Value::Object(created)))
    }

    /// Deletes a Bot, stops its active turns, forgets pause/avatar/grants/session, bumps anchor,
    /// and purges Bot-to-Bot messages.
    pub async fn delete_bot(&self, bot_id: &str) -> Result<(), String> {
        let _ = self.stop_bot_active_turns(bot_id).await;
        let _ignored = self.bot_store.delete(bot_id);
        let _ignored = self.capability_store.delete_bot_authority(bot_id);
        let _ignored = self.managed_workspace.delete_home(bot_id);
        let _ignored = self.pauses.forget_bot(bot_id);
        let _ignored = self.avatars.delete_bot(bot_id);
        let _ignored = self.bump_anchor();
        let session_path = self.durable_session_path(bot_id);
        if session_path.exists() {
            let _ignored = fs::remove_file(&session_path);
        }
        if let Ok(Some(mut grants)) = read_json::<Value>(&self.grants_file())
            && let Some(obj) = grants.as_object_mut()
        {
            obj.remove(bot_id);
            let _ignored = atomic_json(&self.grants_file(), &grants);
        }
        let purge_dir = self.agent_dir.join("bots").join("pending-purge");
        let _ignored = ensure_private_dir_0700(&purge_dir);
        let purge_file = purge_dir.join(format!("{bot_id}.json"));
        let _ignored = atomic_json(&purge_file, &json!({ "botId": bot_id, "deletedAt": self.clock.now_ms() }));
        let _ignored = self.purge_messages_for_bot(bot_id);
        Ok(())
    }

    /// Returns whether `bot_id` is currently paused (fails closed on corrupt `bot-pauses.json`).
    pub fn is_paused(&self, bot_id: &str) -> Result<bool, String> {
        Ok(self.pauses.get(bot_id).map_err(|e| e.to_string())?.is_some())
    }

    /// Pauses `bot_id`, cancels any active durable or legacy turns, transitions a running durable
    /// submission to `"interrupted"`, updates signals, and emits an SSE snapshot.
    pub async fn pause_bot(&self, bot_id: &str, by: BotPauseOrigin) -> Result<Value, String> {
        if self.get_bot(bot_id)?.is_none() {
            return Err(format!("Bot {bot_id} no longer exists."));
        }
        let rec = self.pauses.pause(bot_id, by).map_err(|e| e.to_string())?;
        let interrupted = self.stop_bot_active_turns(bot_id).await;
        if let Some(ref sub_id) = interrupted
            && let Ok(mut doc) = self.read_durable_session(bot_id)
            && let Some(obj) = doc.as_object_mut()
        {
            obj.insert("status".to_owned(), Value::String("interrupted".to_owned()));
            obj.insert("interruptedSubmission".to_owned(), Value::String(sub_id.clone()));
            obj.insert("runningSubmission".to_owned(), Value::Null);
            let _ignored = self.write_durable_session(bot_id, &doc);
        }
        self.emit_remote_snapshot(bot_id);
        self.signals.set_needs_you(bot_id, false).await;
        let mut out = json!({
            "botId": bot_id,
            "paused": true,
            "by": rec.by.as_str(),
            "since": rec.since,
        });
        if let Some(sub_id) = interrupted {
            out["interrupted"] = Value::String(sub_id);
        }
        Ok(out)
    }

    /// Unpauses `bot_id`. An interrupted durable turn remains `"interrupted"` waiting for an
    /// explicit `resume`.
    pub async fn unpause_bot(&self, bot_id: &str) -> Result<Value, String> {
        let cleared = self.pauses.unpause(bot_id).map_err(|e| e.to_string())?;
        self.emit_remote_snapshot(bot_id);
        self.signals.set_needs_you(bot_id, false).await;
        Ok(json!({
            "botId": bot_id,
            "paused": false,
            "wasPaused": cleared.is_some(),
        }))
    }

    /// Reads `bot_id`'s persisted markdown memory file.
    pub fn view_memory(&self, bot_id: &str) -> String {
        fs::read_to_string(self.bot_memory_file(bot_id)).unwrap_or_default()
    }

    /// Writes `bot_id`'s markdown memory file after scanning for prompt-injection threats.
    pub fn write_memory(&self, bot_id: &str, content: &str) -> Result<(), String> {
        if matches!(aiden_bots::memory::scan_memory_text(content), aiden_bots::memory::MemoryScanResult::Blocked(_)) {
            return Err(aiden_bots::memory::BOT_MEMORY_BLOCKED_MESSAGE.to_owned());
        }
        let p = self.bot_memory_file(bot_id);
        if let Some(parent) = p.parent() {
            ensure_private_dir_0700(parent)?;
        }
        fs::write(&p, content).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            let _ignored = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    /// Returns whether global Bot-to-Bot messaging is enabled (`aiden.json` `botMessaging`).
    pub fn global_bot_messaging_enabled(&self) -> bool {
        read_json::<Value>(&self.agent_dir.join("aiden.json"))
            .ok()
            .flatten()
            .and_then(|v| v.get("botMessaging").and_then(Value::as_bool))
            .unwrap_or(true)
    }

    /// Sets global Bot-to-Bot messaging (`false` stored explicitly, `true` represented by absence).
    pub fn set_global_bot_messaging(&self, enabled: bool) -> Result<Value, String> {
        let path = self.agent_dir.join("aiden.json");
        let mut doc = read_json::<Value>(&path)?.unwrap_or_else(|| json!({}));
        if let Some(obj) = doc.as_object_mut() {
            if enabled {
                obj.remove("botMessaging");
            } else {
                obj.insert("botMessaging".to_owned(), Value::Bool(false));
            }
        }
        atomic_json(&path, &doc)?;
        Ok(json!({ "enabled": enabled }))
    }

    fn read_messages_doc(&self) -> Result<Value, String> {
        Ok(read_json::<Value>(&self.messages_file())?.unwrap_or_else(|| json!({ "version": 1, "messages": [] })))
    }

    fn write_messages_doc(&self, doc: &Value) -> Result<(), String> {
        let p = self.messages_file();
        if let Some(parent) = p.parent() {
            ensure_private_dir_0700(parent)?;
        }
        atomic_json(&p, doc)?;
        #[cfg(unix)]
        {
            let _ignored = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    fn purge_messages_for_bot(&self, bot_id: &str) -> Result<(), String> {
        let mut doc = self.read_messages_doc()?;
        if let Some(arr) = doc.get_mut("messages").and_then(Value::as_array_mut) {
            arr.retain(|m| {
                m.get("fromBotId").and_then(Value::as_str) != Some(bot_id)
                    && m.get("toBotId").and_then(Value::as_str) != Some(bot_id)
            });
        }
        self.write_messages_doc(&doc)
    }

    /// Lists persisted Bot-to-Bot messages (optionally filtered to `bot_id`).
    pub fn list_bot_messages(&self, bot_id: Option<&str>) -> Result<Vec<Value>, String> {
        let doc = self.read_messages_doc()?;
        let msgs = doc.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(match bot_id {
            Some(id) => msgs
                .into_iter()
                .filter(|m| {
                    m.get("fromBotId").and_then(Value::as_str) == Some(id)
                        || m.get("toBotId").and_then(Value::as_str) == Some(id)
                })
                .collect(),
            None => msgs,
        })
    }

    /// Sends a Bot-to-Bot message (`message_bot` tool), enforcing global & per-Bot switches,
    /// pauses, spending limits, recipient existence, self-message refusal, and max 3-hop depth.
    pub async fn send_bot_message(
        &self,
        from_bot_id: &str,
        to_bot_ref: &str,
        text: &str,
        chain_depth: u32,
        deliver_to_recipient: bool,
    ) -> Result<Value, String> {
        if !self.global_bot_messaging_enabled() {
            return Err("switched_off: Bot-to-Bot messaging is turned off in settings.".to_owned());
        }
        if chain_depth >= 3 {
            return Err("chain_too_deep: Bot reply chain limit reached (maximum 3 hops).".to_owned());
        }
        let sender = self
            .get_bot(from_bot_id)?
            .ok_or_else(|| format!("unknown_bot: Sender Bot {from_bot_id} does not exist."))?;
        let recipient = match self.get_bot(to_bot_ref)? {
            Some(b) => b,
            None => self
                .list_bots()?
                .into_iter()
                .find(|b| b.get("name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(to_bot_ref)))
                .ok_or_else(|| format!("unknown_bot: Recipient Bot {to_bot_ref} does not exist."))?,
        };
        let to_bot_id = recipient
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("unknown_bot: Recipient Bot {to_bot_ref} missing id."))?
            .to_owned();
        if from_bot_id == to_bot_id {
            return Err("switched_off: A Bot cannot message itself.".to_owned());
        }
        let sender_can_send = sender
            .get("messagesOtherBots")
            .and_then(Value::as_bool)
            .or_else(|| sender.get("botMessaging").and_then(|bm| bm.get("send")).and_then(Value::as_bool))
            .unwrap_or(true);
        if !sender_can_send {
            return Err(format!("switched_off: Bot {from_bot_id} is not allowed to send messages to other Bots."));
        }
        let recip_can_recv = recipient
            .get("acceptsBotMessages")
            .and_then(Value::as_bool)
            .or_else(|| recipient.get("botMessaging").and_then(|bm| bm.get("receive")).and_then(Value::as_bool))
            .unwrap_or(true);
        if !recip_can_recv {
            return Err(format!("switched_off: Bot {to_bot_id} does not accept messages from other Bots."));
        }
        if self.is_paused(from_bot_id)? {
            return Err(format!("bot_paused: Bot {from_bot_id} is paused."));
        }
        if self.is_paused(&to_bot_id)? {
            return Err(format!("bot_paused: Bot {to_bot_id} is paused and cannot receive messages."));
        }
        match self.spending.refusal(&to_bot_id, recipient.get("name").and_then(Value::as_str), None) {
            Ok(Some(refusal)) => return Err(format!("spending_limit: {refusal}")),
            Ok(None) => {}
            Err(err) => return Err(format!("unavailable: {err}")),
        }
        let msg_id = format!("bmsg_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..16]);
        let record = json!({
            "id": msg_id,
            "fromBotId": from_bot_id,
            "toBotId": to_bot_id,
            "text": text,
            "chainDepth": chain_depth,
            "createdAt": self.clock.now_ms(),
        });
        let mut doc = self.read_messages_doc()?;
        if let Some(arr) = doc.get_mut("messages").and_then(Value::as_array_mut) {
            arr.push(record.clone());
        }
        self.write_messages_doc(&doc)?;

        if deliver_to_recipient && self.is_durable_active() {
            let framed = aiden_bots::messages::framing::bot_message_input_text(
                sender.get("name").and_then(Value::as_str).unwrap_or(from_bot_id),
                (chain_depth + 1) as u8,
                text,
            );
            let req_id = format!("botreply:{msg_id}:{}", chain_depth + 1);
            let reply =
                Box::pin(self.send_durable_with_depth(&to_bot_id, &framed, Some(&req_id), None, None, chain_depth + 1))
                    .await?;
            return Ok(json!({
                "id": msg_id,
                "fromBotId": from_bot_id,
                "toBotId": to_bot_id,
                "text": text,
                "message": record,
                "reply": reply,
            }));
        }
        Ok(json!({
            "id": msg_id,
            "fromBotId": from_bot_id,
            "toBotId": to_bot_id,
            "text": text,
            "message": record,
        }))
    }

    fn read_durable_session(&self, bot_id: &str) -> Result<Value, String> {
        let path = self.durable_session_path(bot_id);
        let default = json!({
            "version": 1,
            "botId": bot_id,
            "status": "idle",
            "runningSubmission": Value::Null,
            "interruptedSubmission": Value::Null,
            "entries": [],
            "completedRequestIds": [],
        });
        let mut doc = read_json::<Value>(&path)?.unwrap_or(default);
        // Crash recovery: if a previous process died with a running submission, surface `"interrupted"`.
        let in_memory_active = self.active_durable_turns.try_lock().is_ok_and(|m| m.contains_key(bot_id));
        if !in_memory_active
            && let Some(running) = doc.get("runningSubmission").and_then(Value::as_str).map(ToOwned::to_owned)
            && let Some(obj) = doc.as_object_mut()
        {
            obj.insert("status".to_owned(), Value::String("interrupted".to_owned()));
            obj.insert("interruptedSubmission".to_owned(), Value::String(running));
            obj.insert("runningSubmission".to_owned(), Value::Null);
            let _ignored = self.write_durable_session(bot_id, &doc);
        }
        Ok(doc)
    }

    fn write_durable_session(&self, bot_id: &str, doc: &Value) -> Result<(), String> {
        let path = self.durable_session_path(bot_id);
        if let Some(parent) = path.parent() {
            ensure_private_dir_0700(parent)?;
        }
        atomic_json(&path, doc)?;
        #[cfg(unix)]
        {
            let _ignored = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    /// Returns the durable session snapshot for `bot_id` (including pause state).
    pub async fn durable_session_snapshot(&self, bot_id: &str) -> Result<Value, String> {
        let mut doc = self.read_durable_session(bot_id)?;
        let paused = self.pauses.get(bot_id).map_err(|e| e.to_string())?;
        let state = if paused.is_some() {
            "unavailable".to_owned()
        } else {
            doc.get("status").and_then(Value::as_str).unwrap_or("idle").to_owned()
        };
        if let Some(obj) = doc.as_object_mut() {
            obj.insert("state".to_owned(), Value::String(state));
            if let Some(pause) = paused {
                obj.insert("paused".to_owned(), json!({ "since": pause.since, "by": pause.by.as_str() }));
            }
        }
        Ok(doc)
    }

    fn emit_remote_snapshot(&self, bot_id: &str) {
        if let Ok(mut doc) = self.read_durable_session(bot_id) {
            let paused = self.pauses.get(bot_id).ok().flatten();
            let state = if paused.is_some() {
                "unavailable".to_owned()
            } else {
                doc.get("status").and_then(Value::as_str).unwrap_or("idle").to_owned()
            };
            if let Some(obj) = doc.as_object_mut() {
                obj.insert("state".to_owned(), Value::String(state));
                if let Some(pause) = paused {
                    obj.insert("paused".to_owned(), json!({ "since": pause.since, "by": pause.by.as_str() }));
                }
            }
            let _ignored = self.session_event_tx.send((bot_id.to_owned(), doc));
        }
    }

    /// Closes all open `/api/aiden/v1/bots/{id}/session/events` SSE streams belonging to `device_id`.
    pub fn revoke_device_streams(&self, device_id: &str) {
        let tokens = self
            .device_sse_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(device_id)
            .unwrap_or_default();
        for tok in tokens {
            tok.cancel();
        }
    }

    /// Enables durable Bot sessions atomically under [`LegacyBotChatFence`].
    pub async fn enable_durable(&self) -> Result<Value, String> {
        let res = enable_cli_durable_bots(&self.agent_dir, &self.daemon_chats, &self.fence, 15_000).await?;
        self.durable_latched.store(true, Ordering::SeqCst);
        Ok(res)
    }

    /// Resolves a Bot's EXPLICITLY BOUND `(provider_id, model_id, ResolvedCliRuntime)` with bound
    /// live authority revalidation. REFUSES (never falls back to another provider/model!) when no
    /// model is bound.
    fn resolve_bound_bot_model(
        &self,
        bot_id: &str,
        bot: &Value,
    ) -> Result<(String, String, ResolvedCliRuntime), String> {
        let mut bound: Option<(String, String)> = None;
        if let Ok(Some(auth)) = self.capability_store.get_bot_model_authority(bot_id)
            && !auth.binding.source_provider_id.trim().is_empty()
            && !auth.binding.source_model_id.trim().is_empty()
        {
            bound = Some((auth.binding.source_provider_id, auth.binding.source_model_id));
        }
        if bound.is_none()
            && let (Some(p), Some(m)) = (
                bot.get("providerId").or_else(|| bot.get("provider")).and_then(Value::as_str),
                bot.get("model").and_then(Value::as_str),
            )
            && !p.trim().is_empty()
            && !m.trim().is_empty()
        {
            bound = Some((p.trim().to_owned(), m.trim().to_owned()));
        }
        if bound.is_none()
            && let Ok(Some(chat)) = self.application.get_canonical_chat(bot_id)
            && let (Some(p), Some(m)) = (chat.provider_id, chat.model)
            && !p.trim().is_empty()
            && !m.trim().is_empty()
        {
            bound = Some((p.trim().to_owned(), m.trim().to_owned()));
        }
        let Some((provider_id, model_id)) = bound else {
            return Err(format!(
                "Bot {bot_id} has no bound model. Configure a provider and model for this Bot before sending."
            ));
        };

        // Resolve provider transport & live credentials via `CliModelRuntime` (handles models.json,
        // auth.json including locked OAuth refresh, Anthropic Messages, OpenAI Responses, OpenAI
        // Completions, Google, and environment variables).
        let runtime = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone())?;
        let reval = self.make_authority_revalidator(bot_id);
        runtime.bind_authority(reval);
        let resolved = runtime.resolve_runtime_for_provider_or_custom(&provider_id, &model_id)?;
        Ok((provider_id, model_id, resolved))
    }

    fn make_authority_revalidator(&self, bot_id: &str) -> Arc<dyn Fn() -> Result<(), String> + Send + Sync> {
        let agent_dir = self.agent_dir.clone();
        let pauses = Arc::clone(&self.pauses);
        let bot_id_owned = bot_id.to_owned();
        Arc::new(move || {
            if pauses.get(&bot_id_owned).map_err(|e| e.to_string())?.is_some() {
                return Err(format!("paused_by_person: Bot {bot_id_owned} is paused."));
            }
            let notice_file = agent_dir.join("authority").join("bot-notice.json");
            let notice_ok = read_json::<Value>(&notice_file)
                .ok()
                .flatten()
                .and_then(|v| v.get("acknowledged").and_then(Value::as_bool))
                .unwrap_or(false);
            if !notice_ok {
                return Err("Bot access notice must be acknowledged (`aiden bots acknowledge`).".to_owned());
            }
            let anchor_file = agent_dir.join("authority").join("bot-anchor.json");
            let current_anchor = read_json::<Value>(&anchor_file)
                .ok()
                .flatten()
                .and_then(|v| v.get("generation").and_then(Value::as_u64))
                .unwrap_or(1);
            let grants_file = agent_dir.join("authority").join("bot-grants.json");
            let all = read_json::<Value>(&grants_file)?.unwrap_or_else(|| json!({}));
            if let Some(grant) = all.get(&bot_id_owned) {
                if let Some(grant_gen) = grant.get("anchorGeneration").and_then(Value::as_u64)
                    && grant_gen > current_anchor
                {
                    return Err("Bot authority anchor rollback detected; grants refused.".to_owned());
                }
                if let Some(expected_fp) = grant.get("mcpFingerprint").and_then(Value::as_str)
                    && grant.get("mcpServers").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                {
                    let mcp_raw = fs::read_to_string(agent_dir.join("aiden-mcp.json")).unwrap_or_default();
                    let mut hasher = Sha256::new();
                    hasher.update(mcp_raw.as_bytes());
                    let actual_fp: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
                    if expected_fp != actual_fp {
                        return Err("MCP configuration changed; Bot authority lease invalidated.".to_owned());
                    }
                }
            }
            Ok(())
        })
    }

    fn provider_auth_type(&self, provider_id: &str) -> Option<String> {
        let auth_doc = read_json::<Value>(&self.agent_dir.join("auth.json")).ok().flatten()?;
        let entry = auth_doc.get("entries").and_then(|e| e.get(provider_id)).or_else(|| auth_doc.get(provider_id))?;
        entry.get("type").and_then(Value::as_str).map(ToOwned::to_owned)
    }

    /// Sends one user turn to a durable Bot, preserving full conversation history (including
    /// intermediate tool-call & tool-result turns), real authority-gated capabilities, spending
    /// enforcement, pending approvals, usage recording, and refusing unbound models.
    pub async fn send_durable(
        &self,
        bot_id: &str,
        text: &str,
        request_id: Option<&str>,
        attachments: Option<Vec<Value>>,
    ) -> Result<Value, String> {
        self.send_durable_with_depth(bot_id, text, request_id, attachments, None, 0).await
    }

    async fn send_durable_turn(
        &self,
        bot_id: &str,
        text: &str,
        request_id: Option<&str>,
        external_cancel: Option<CancellationToken>,
    ) -> Result<Value, String> {
        if !self.is_durable_active() {
            return Err("Run bots enable-durable, then restart the daemon.".to_owned());
        }
        self.send_durable_with_depth(bot_id, text, request_id, None, external_cancel, 0).await
    }

    async fn send_durable_with_depth(
        &self,
        bot_id: &str,
        text: &str,
        request_id: Option<&str>,
        attachments: Option<Vec<Value>>,
        external_cancel: Option<CancellationToken>,
        chain_depth: u32,
    ) -> Result<Value, String> {
        if self.is_paused(bot_id)? {
            return Err(format!("paused_by_person: Bot {bot_id} is paused."));
        }
        let bot = self.get_bot(bot_id)?.ok_or_else(|| "This Bot no longer exists.".to_owned())?;
        let grant = self.verify_bot_authority(bot_id)?;
        let run_id_for_spend = request_id.filter(|rid| rid.starts_with("routine:"));
        if let Some(refusal) =
            self.spending.refusal(bot_id, bot.get("name").and_then(Value::as_str), run_id_for_spend)?
        {
            return Err(refusal);
        }

        let mut session = self.read_durable_session(bot_id)?;
        if session.get("status").and_then(Value::as_str) == Some("interrupted") {
            return Err("Bot turn was interrupted. Resume or dismiss before sending a new message.".to_owned());
        }
        if let Some(req_id) = request_id
            && session
                .get("completedRequestIds")
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(req_id)))
        {
            return Ok(json!({
                "deduped": true,
                "requestId": req_id,
                "session": session,
            }));
        }

        // Refuse immediately if the Bot has no explicitly bound model (never fall back silently).
        let _ = self.resolve_bound_bot_model(bot_id, &bot)?;

        let submission_id = request_id
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("sub_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..12]));
        let cancel = external_cancel.map_or_else(CancellationToken::new, |t| t.child_token());
        {
            let mut active = self.active_durable_turns.lock().await;
            if active.contains_key(bot_id) {
                return Err(format!("Bot {bot_id} already has a running turn."));
            }
            active.insert(
                bot_id.to_owned(),
                ActiveDurableTurn { submission_id: submission_id.clone(), cancel: cancel.clone() },
            );
        }

        if let Some(obj) = session.as_object_mut() {
            obj.insert("status".to_owned(), Value::String("running".to_owned()));
            obj.insert("runningSubmission".to_owned(), Value::String(submission_id.clone()));
            obj.insert("runningText".to_owned(), Value::String(text.to_owned()));
        }
        self.write_durable_session(bot_id, &session)?;
        self.emit_remote_snapshot(bot_id);

        let run_res = self
            .execute_durable_turn(DurableTurnParams {
                bot_id,
                bot: &bot,
                grant: &grant,
                session: &session,
                user_text: text,
                attachments: attachments.as_deref(),
                request_id,
                chain_depth,
                cancel: &cancel,
            })
            .await;

        self.active_durable_turns.lock().await.remove(bot_id);

        match run_res {
            Ok(outcome) => {
                let mut updated = self.read_durable_session(bot_id)?;
                let ts = self.clock.now_ms();
                if let Some(obj) = updated.as_object_mut() {
                    obj.insert("status".to_owned(), Value::String("idle".to_owned()));
                    obj.insert("runningSubmission".to_owned(), Value::Null);
                    obj.insert("interruptedSubmission".to_owned(), Value::Null);
                    obj.remove("runningText");
                    obj.remove("pendingApproval");
                    let entries = obj
                        .entry("entries")
                        .or_insert_with(|| json!([]))
                        .as_array_mut()
                        .ok_or_else(|| "Invalid entries array".to_owned())?;
                    let mut user_entry = json!({
                        "id": format!("msg_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..12]),
                        "role": "user",
                        "content": text,
                        "createdAt": ts,
                    });
                    if let Some(atts) = attachments
                        && !atts.is_empty()
                        && let Some(uobj) = user_entry.as_object_mut()
                    {
                        uobj.insert("attachments".to_owned(), Value::Array(atts));
                    }
                    entries.push(user_entry);
                    if outcome.turn_entries.is_empty() {
                        entries.push(json!({
                            "id": format!("msg_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..12]),
                            "role": "assistant",
                            "content": outcome.reply_text,
                            "createdAt": ts,
                        }));
                    } else {
                        entries.extend(outcome.turn_entries);
                    }
                    if let Some(req_id) = request_id {
                        let done = obj
                            .entry("completedRequestIds")
                            .or_insert_with(|| json!([]))
                            .as_array_mut()
                            .ok_or_else(|| "Invalid completedRequestIds".to_owned())?;
                        if !done.iter().any(|v| v.as_str() == Some(req_id)) {
                            done.push(Value::String(req_id.to_owned()));
                        }
                    }
                }
                self.write_durable_session(bot_id, &updated)?;
                self.signals.record_activity(bot_id, ts, json!({ "kind": "completed" })).await;
                self.emit_remote_snapshot(bot_id);
                Ok(json!({
                    "status": "completed",
                    "kind": "completed",
                    "deduped": false,
                    "submissionId": submission_id,
                    "reply": outcome.reply_text,
                    "requestId": request_id,
                    "session": updated,
                }))
            }
            Err(turn_err) => {
                let mut updated = self.read_durable_session(bot_id)?;
                let was_cancelled = cancel.is_cancelled();
                let ts = self.clock.now_ms();
                if let Some(obj) = updated.as_object_mut() {
                    obj.insert("runningSubmission".to_owned(), Value::Null);
                    obj.remove("pendingApproval");
                    if was_cancelled {
                        obj.insert("status".to_owned(), Value::String("interrupted".to_owned()));
                        obj.insert("interruptedSubmission".to_owned(), Value::String(submission_id.clone()));
                    } else {
                        obj.insert("status".to_owned(), Value::String("idle".to_owned()));
                        obj.remove("runningText");
                        if !turn_err.partial_entries.is_empty()
                            && let Some(entries) = obj.entry("entries").or_insert_with(|| json!([])).as_array_mut()
                        {
                            let mut user_entry = json!({
                                "id": format!("msg_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..12]),
                                "role": "user",
                                "content": text,
                                "createdAt": ts,
                            });
                            if let Some(atts) = attachments
                                && !atts.is_empty()
                                && let Some(uobj) = user_entry.as_object_mut()
                            {
                                uobj.insert("attachments".to_owned(), Value::Array(atts));
                            }
                            entries.push(user_entry);
                            entries.extend(turn_err.partial_entries);
                        }
                    }
                }
                let _ignored = self.write_durable_session(bot_id, &updated);
                self.emit_remote_snapshot(bot_id);
                if was_cancelled {
                    return Ok(json!({
                        "status": "interrupted",
                        "kind": "interrupted",
                        "submissionId": submission_id,
                        "session": updated,
                    }));
                }
                Err(turn_err.message)
            }
        }
    }

    /// Dismisses an interrupted durable Bot turn idempotently without invoking the provider.
    pub async fn dismiss_durable(&self, bot_id: &str, request_id: Option<&str>) -> Result<Value, String> {
        let mut session = self.read_durable_session(bot_id)?;
        if let Some(obj) = session.as_object_mut() {
            obj.insert("status".to_owned(), Value::String("idle".to_owned()));
            obj.insert("interruptedSubmission".to_owned(), Value::Null);
            obj.insert("runningSubmission".to_owned(), Value::Null);
            obj.remove("runningText");
            obj.remove("pendingApproval");
        }
        self.write_durable_session(bot_id, &session)?;
        self.emit_remote_snapshot(bot_id);
        Ok(json!({ "botId": bot_id, "dismissed": true, "requestId": request_id, "session": session }))
    }

    /// Resumes an interrupted durable Bot turn once unpaused.
    pub async fn resume_durable(&self, bot_id: &str, request_id: Option<&str>) -> Result<Value, String> {
        if self.is_paused(bot_id)? {
            return Err(format!("paused_by_person: Bot {bot_id} is paused."));
        }
        let mut session = self.read_durable_session(bot_id)?;
        if let Some(req_id) = request_id
            && session
                .get("completedRequestIds")
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(req_id)))
        {
            return Ok(json!({ "deduped": true, "status": "completed", "requestId": req_id, "session": session }));
        }
        if session.get("status").and_then(Value::as_str) != Some("interrupted") {
            return Err(format!("Bot {bot_id} has no interrupted turn to resume."));
        }
        let prev_text = session
            .get("runningText")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Continue from where you were interrupted.")
            .to_owned();
        if let Some(obj) = session.as_object_mut() {
            obj.insert("status".to_owned(), Value::String("idle".to_owned()));
            obj.insert("interruptedSubmission".to_owned(), Value::Null);
            obj.remove("runningText");
            obj.remove("pendingApproval");
        }
        self.write_durable_session(bot_id, &session)?;
        self.send_durable(bot_id, &prev_text, request_id, None).await
    }

    async fn execute_durable_turn(
        &self,
        params: DurableTurnParams<'_>,
    ) -> Result<DurableTurnOutcome, DurableTurnError> {
        let DurableTurnParams { bot_id, bot, grant, session, user_text, attachments, request_id, chain_depth, cancel } =
            params;
        let (provider_id, model_id, resolved) = self.resolve_bound_bot_model(bot_id, bot)?;
        let bot_name = bot.get("name").and_then(Value::as_str);
        let instructions = bot.get("instructions").and_then(Value::as_str).unwrap_or("");
        let memory_text = self.view_memory(bot_id);
        let run_id_for_spend = request_id.filter(|rid| rid.starts_with("routine:"));
        let is_local_model = matches!(provider_id.as_str(), "ollama" | "lmstudio");
        let auth_type = self.provider_auth_type(&provider_id);

        // 1. Assemble strictly verified authority grants (file locations, shell, MCP, skills,
        //    web_search, vision, subagents, approvals). NEVER fall back to ungranted write/shell!
        let has_explicit_grant = grant.get("anchorGeneration").is_some()
            || grant.get("updatedAt").is_some()
            || grant.get("shell").is_some()
            || grant.get("botHome").is_some()
            || grant.get("fullMac").is_some()
            || grant.get("approvedLocations").is_some()
            || grant.get("approvalRequired").is_some()
            || grant.get("approvalTools").is_some()
            || grant.get("readOnly").is_some();
        let policy = self.capability_store.get_bot_policy(bot_id).ok();
        let policy_binding = self.capability_store.get_bot_binding(bot_id).ok().flatten();
        let policy_custom = policy.as_ref().and_then(|p| p.custom.as_ref());
        let read_only = grant.get("readOnly").and_then(Value::as_bool).unwrap_or(false);
        let allowed_tools: Option<HashSet<String>> = bot
            .get("allowedTools")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .filter(|set: &HashSet<String>| !set.is_empty());

        // Shell is NEVER enabled unless explicitly granted!
        let shell_enabled = match grant.get("shell") {
            Some(Value::Bool(v)) => *v,
            Some(Value::Object(obj)) => obj.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            _ => !has_explicit_grant && policy_custom.is_some_and(|c| c.shell_enabled),
        };

        let bot_home_dir = self.bot_workspace_dir(bot_id);
        let mut locations: Vec<BotFileToolLocation> = Vec::new();
        let mut seen_location_ids: HashSet<String> = HashSet::new();
        let mut seen_location_roots: HashSet<PathBuf> = HashSet::new();

        let bot_home_granted = match grant.get("botHome").and_then(Value::as_bool) {
            Some(v) => v,
            None if has_explicit_grant => false,
            None => {
                if policy.as_ref().is_some_and(|p| p.access_mode == "custom") {
                    policy_custom.is_some_and(|c| c.file_scope_ids.iter().any(|id| id == "builtin.bot_home.v1"))
                } else {
                    bot.get("accessMode").and_then(Value::as_str) != Some("none")
                }
            }
        };
        if bot_home_granted {
            ensure_private_dir_0700(&bot_home_dir)?;
            let canonical_home = fs::canonicalize(&bot_home_dir).unwrap_or_else(|_| bot_home_dir.clone());
            let home_id = pin_dir_identity(&canonical_home);
            seen_location_ids.insert("builtin.bot_home.v1".to_owned());
            seen_location_roots.insert(canonical_home.clone());
            locations.push(BotFileToolLocation {
                id: "builtin.bot_home.v1".to_owned(),
                label: "Bot folder".to_owned(),
                root: canonical_home,
                expected_identity: home_id,
                access: Some(if read_only { BotFileToolAccess::Read } else { BotFileToolAccess::Write }),
            });
        }

        let full_mac_granted = match grant.get("fullMac").and_then(Value::as_bool) {
            Some(v) => v,
            None => {
                !has_explicit_grant
                    && policy_custom.is_some_and(|c| c.file_scope_ids.iter().any(|id| id == "builtin.full_mac.v1"))
            }
        };
        if full_mac_granted {
            let root = PathBuf::from("/");
            if seen_location_ids.insert("builtin.full_mac.v1".to_owned()) && seen_location_roots.insert(root.clone()) {
                locations.push(BotFileToolLocation {
                    id: "builtin.full_mac.v1".to_owned(),
                    label: "This computer".to_owned(),
                    root,
                    expected_identity: None,
                    access: Some(if read_only { BotFileToolAccess::Read } else { BotFileToolAccess::Write }),
                });
            }
        }

        // Explicitly granted external folders (each verified & pinned to its live device/inode).
        if let Some(folders) = grant.get("folders").and_then(Value::as_array) {
            for (idx, folder) in folders.iter().enumerate() {
                let (path_str, folder_ro, label_opt, id_opt) = match folder {
                    Value::String(s) => (Some(s.as_str()), read_only, None, None),
                    Value::Object(obj) => {
                        let p = obj.get("path").and_then(Value::as_str);
                        let ro = read_only
                            || obj.get("readOnly").and_then(Value::as_bool).unwrap_or(false)
                            || obj.get("access").and_then(Value::as_str) == Some("read");
                        let lbl = obj.get("label").and_then(Value::as_str);
                        let fid = obj.get("id").and_then(Value::as_str);
                        (p, ro, lbl, fid)
                    }
                    _ => (None, read_only, None, None),
                };
                let Some(p) = path_str.filter(|s| !s.trim().is_empty()) else {
                    continue;
                };
                let canonical = fs::canonicalize(p).map_err(|_| format!("Granted Bot folder is unavailable: {p}"))?;
                let loc_id = id_opt.map(ToOwned::to_owned).unwrap_or_else(|| format!("folder.{idx}"));
                if seen_location_ids.insert(loc_id.clone()) && seen_location_roots.insert(canonical.clone()) {
                    locations.push(BotFileToolLocation {
                        id: loc_id,
                        label: label_opt.unwrap_or("Granted folder").to_owned(),
                        root: canonical.clone(),
                        expected_identity: pin_dir_identity(&canonical),
                        access: Some(if folder_ro { BotFileToolAccess::Read } else { BotFileToolAccess::Write }),
                    });
                }
            }
        }

        // Approved locations from remote.json (verified against stored device/inode identity and
        // `scopeFingerprint` covering `{device, inode, policyRevision}`).
        let mut approved_loc_ids: Vec<String> = Vec::new();
        let mut expected_loc_fingerprints: HashMap<String, String> = HashMap::new();
        if let Some(binding) = policy_binding.as_ref() {
            for scope in &binding.file_scopes {
                expected_loc_fingerprints.insert(scope.source_id.clone(), scope.scope_fingerprint.clone());
            }
        }
        if let Some(fps) = grant.get("approvedLocationFingerprints").and_then(Value::as_object) {
            for (loc_id, fp_val) in fps {
                if let Some(fp) = fp_val.as_str() {
                    expected_loc_fingerprints.insert(loc_id.clone(), fp.to_owned());
                }
            }
        }
        if let Some(arr) = grant.get("approvedLocations").and_then(Value::as_array) {
            for item in arr {
                match item {
                    Value::String(id) if !approved_loc_ids.contains(id) => approved_loc_ids.push(id.clone()),
                    Value::Object(obj) => {
                        if let Some(id) = obj.get("id").and_then(Value::as_str) {
                            if !approved_loc_ids.iter().any(|existing| existing == id) {
                                approved_loc_ids.push(id.to_owned());
                            }
                            if let Some(fp) = obj.get("scopeFingerprint").and_then(Value::as_str) {
                                expected_loc_fingerprints.insert(id.to_owned(), fp.to_owned());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if !has_explicit_grant && let Some(custom) = policy_custom {
            for id in &custom.file_scope_ids {
                if id != "builtin.bot_home.v1" && id != "builtin.full_mac.v1" && !approved_loc_ids.contains(id) {
                    approved_loc_ids.push(id.clone());
                }
            }
        }
        if !approved_loc_ids.is_empty() {
            let live_roots = read_live_approved_roots_from_disk(&self.agent_dir);
            for loc_id in approved_loc_ids {
                let candidate = live_roots
                    .iter()
                    .find(|item| item.get("id").and_then(Value::as_str) == Some(loc_id.as_str()))
                    .ok_or_else(|| "The approved Bot folder is unavailable.".to_owned())?;
                let root_path = candidate
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "The approved Bot folder is unavailable.".to_owned())?;
                let canonical =
                    fs::canonicalize(root_path).map_err(|_| "The approved Bot folder is unavailable.".to_owned())?;
                let actual_id =
                    pin_dir_identity(&canonical).ok_or_else(|| "The approved Bot folder changed.".to_owned())?;
                if let (Some(exp_dev), Some(exp_ino)) = (
                    candidate
                        .get("device")
                        .and_then(|v| v.as_str().map(ToOwned::to_owned).or_else(|| v.as_u64().map(|n| n.to_string()))),
                    candidate
                        .get("inode")
                        .and_then(|v| v.as_str().map(ToOwned::to_owned).or_else(|| v.as_u64().map(|n| n.to_string()))),
                ) && (actual_id.device != exp_dev || actual_id.inode != exp_ino)
                {
                    return Err("The approved Bot folder changed.".to_owned().into());
                }
                let live_fp = approved_root_scope_fingerprint(candidate, Some(&actual_id));
                match expected_loc_fingerprints.get(&loc_id) {
                    Some(expected_fp) if expected_fp == &live_fp => {}
                    _ => return Err("The approved Bot folder changed.".to_owned().into()),
                }
                let label = candidate.get("label").and_then(Value::as_str).unwrap_or(&loc_id).to_owned();
                if seen_location_ids.insert(loc_id.clone()) && seen_location_roots.insert(canonical.clone()) {
                    locations.push(BotFileToolLocation {
                        id: loc_id,
                        label,
                        root: canonical,
                        expected_identity: Some(actual_id),
                        access: Some(if read_only { BotFileToolAccess::Read } else { BotFileToolAccess::Write }),
                    });
                }
            }
        }

        // Build real Bot file tools strictly over granted locations (NEVER ungranted fallback!).
        let working_dir = locations.first().map(|l| l.root.clone()).unwrap_or_else(|| bot_home_dir.clone());
        let protected_agent_dir = self.agent_dir.clone();
        let protected_bot_home = bot_home_dir.clone();
        let mut admitted_specs: Vec<ToolSpec> = if let Some((default_location, additional)) = locations.split_first() {
            build_bot_file_tools(BotFileToolRouterOptions {
                default_location: default_location.clone(),
                additional_locations: additional.to_vec(),
                late_location: None,
                late_locations: Vec::new(),
                protected_roots: Some(Arc::new(move || {
                    vec![BotFileToolProtectedRoot::WithExceptions {
                        root: protected_agent_dir.clone(),
                        except: vec![protected_bot_home.clone()],
                    }]
                })),
                temporary_private_roots: None,
                on_write: None,
            })?
        } else {
            Vec::new()
        };

        // Add `run_command` ONLY when shell is explicitly granted (`authority.shell.enabled`).
        if shell_enabled {
            ensure_private_dir_0700(&working_dir)?;
            let env_pairs: Vec<(String, String)> = self.env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
            let coding = build_pinned_coding_tools(
                &working_dir,
                CodingToolsOptions::new(env_pairs, Arc::clone(&self.clock)),
                None,
            )
            .map_err(|e| e.message)?;
            if let Some(run_cmd) = coding.into_iter().find(|t| t.name == "run_command") {
                admitted_specs.push(run_cmd);
            }
        }
        if let Some(ref allow) = allowed_tools {
            admitted_specs.retain(|t| allow.contains(&t.name));
        }

        // 2. Schema-fenced MCP tools (ONLY granted servers, NEVER synthetic schemas, NEVER ungranted servers).
        let mut granted_mcp_ids: HashSet<String> = grant
            .get("mcpServers")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .unwrap_or_default();
        if let Some(custom) = policy_custom {
            for mcp_id in &custom.connection_ids {
                granted_mcp_ids.insert(mcp_id.clone());
            }
        }
        let custom_tool_allowlist: HashSet<String> = grant
            .get("customTools")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .unwrap_or_default();
        // 2. Fail-closed schema-fenced MCP tools: admit ONLY tools that have a stored grant in
        //    `mcpToolGrants` (or bound policy connections) AND whose live descriptor still matches
        //    that stored grant. Never derive grant facts from the live descriptor at admission!
        let mut stored_mcp_tool_grants: HashMap<(String, String), BotRuntimeMcpToolAuthority> = HashMap::new();
        let mut stored_unscoped_mcp_grants: Vec<BotRuntimeMcpToolAuthority> = Vec::new();
        if let Some(binding) = policy_binding.as_ref() {
            for conn in &binding.connections {
                for tool in &conn.tools {
                    stored_mcp_tool_grants.insert(
                        (conn.source_id.clone(), tool.name.clone()),
                        BotRuntimeMcpToolAuthority {
                            tool_id: tool.exact_fingerprint.clone(),
                            name: tool.name.clone(),
                            effect: tool.effect.clone(),
                            input_schema_fingerprint: tool.input_schema_fingerprint.clone(),
                            output_schema_fingerprint: tool.output_schema_fingerprint.clone(),
                            effect_fingerprint: tool.effect_fingerprint.clone(),
                            exact_fingerprint: tool.exact_fingerprint.clone(),
                        },
                    );
                }
            }
        }
        match grant.get("mcpToolGrants") {
            Some(Value::Object(by_server)) => {
                for (srv_id, entry) in by_server {
                    match entry {
                        Value::Object(by_tool) => {
                            for (tool_name, v) in by_tool {
                                if let Ok(auth) = serde_json::from_value::<BotRuntimeMcpToolAuthority>(v.clone()) {
                                    stored_mcp_tool_grants.insert((srv_id.clone(), tool_name.clone()), auth);
                                }
                            }
                        }
                        Value::Array(arr) => {
                            for v in arr {
                                if let Ok(auth) = serde_json::from_value::<BotRuntimeMcpToolAuthority>(v.clone()) {
                                    stored_mcp_tool_grants.insert((srv_id.clone(), auth.name.clone()), auth);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some(Value::Array(arr)) => {
                for v in arr {
                    if let Ok(auth) = serde_json::from_value::<BotRuntimeMcpToolAuthority>(v.clone()) {
                        if let Some(srv_id) = v.get("serverId").and_then(Value::as_str) {
                            stored_mcp_tool_grants.insert((srv_id.to_owned(), auth.name.clone()), auth);
                        } else {
                            stored_unscoped_mcp_grants.push(auth);
                        }
                    }
                }
            }
            _ => {}
        }

        let mcp_pool = CliMcpPool::new(&self.agent_dir);
        let mut admitted_mcp: Vec<(McpAgentToolHandle, BotRuntimeMcpToolAuthority)> = Vec::new();
        if !granted_mcp_ids.is_empty()
            && (!stored_mcp_tool_grants.is_empty() || !stored_unscoped_mcp_grants.is_empty())
            && let Ok(servers) = mcp_pool.list_servers().await
        {
            for srv in servers {
                let sid = srv.get("id").and_then(Value::as_str).unwrap_or("");
                if !granted_mcp_ids.contains(sid) {
                    continue;
                }
                if let Ok(handles) = mcp_pool.agent_tools(&srv).await {
                    for handle in handles {
                        let stored_grant = stored_mcp_tool_grants
                            .get(&(sid.to_owned(), handle.remote_descriptor.name.clone()))
                            .or_else(|| {
                                stored_unscoped_mcp_grants.iter().find(|g| g.name == handle.remote_descriptor.name)
                            })
                            .cloned();
                        let Some(stored_facts) = stored_grant else {
                            continue;
                        };
                        if !bot_mcp_live_tool_matches_grant(&stored_facts, Some(&handle.remote_descriptor)) {
                            continue;
                        }
                        if !custom_tool_allowlist.is_empty()
                            && !custom_tool_allowlist.contains(&handle.name)
                            && !custom_tool_allowlist.contains(&handle.remote_descriptor.name)
                        {
                            continue;
                        }
                        admitted_mcp.push((handle, stored_facts));
                    }
                }
            }
        }

        // 3. Granted skills (verified at turn start and re-verified on invocation).
        let mut granted_skill_ids: HashSet<String> = grant
            .get("skills")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .unwrap_or_default();
        if let Some(custom) = policy_custom {
            for sid in &custom.skill_ids {
                granted_skill_ids.insert(sid.clone());
            }
        }
        let mut admitted_skills: Vec<DurableBotSkill> = Vec::new();
        if !granted_skill_ids.is_empty() {
            let home_dir = aiden_profile::home_dir(&self.env).unwrap_or_else(|| self.agent_dir.clone());
            let ws_opt = bot_home_dir.exists().then_some(bot_home_dir.as_path());
            let discovered = aiden_skills::discover_skill_candidates_in(
                ws_opt,
                &home_dir,
                &self.agent_dir,
                &aiden_skills::NoSkillDiscoveryHooks,
            )
            .await;
            for skill in discovered {
                if skill.model_invocable == Some(false) {
                    continue;
                }
                if !granted_skill_ids.contains(&skill.name) && !granted_skill_ids.contains(&skill.path) {
                    continue;
                }
                let mut h = Sha256::new();
                h.update(skill.path.as_bytes());
                let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
                admitted_skills.push(DurableBotSkill {
                    tool_name: format!("skill_{}", &hex[..24]),
                    label: sanitize_bot_capability_public_text(&skill.name, 80, "skill"),
                    description: sanitize_bot_capability_public_text(&skill.description, 240, ""),
                    instructions: skill.instructions,
                    path: PathBuf::from(skill.path),
                });
            }
        }

        // 4. Web search (strictly when granted).
        let mut web_search_granted = grant.get("webSearch").and_then(Value::as_bool).unwrap_or(false);
        if self.capability_store.get_bot_web_search_enabled(bot_id).unwrap_or(false) {
            web_search_granted = true;
        }
        if let Some(custom) = policy_custom
            && custom.other_capability_ids.iter().any(|id| id == "web" || id.contains("web_search"))
        {
            web_search_granted = true;
        }
        let ws_env_pairs: Vec<(String, String)> = self.env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let web_search_tool = if web_search_granted {
            serve_web_search_tool(&self.agent_dir.join("web-search.json"), &ws_env_pairs)
        } else {
            None
        };

        // 5. Vision analysis tool (strictly when a vision provider/model is granted).
        let vision_grant: Option<(String, String)> = grant
            .get("visionProvider")
            .and_then(Value::as_object)
            .and_then(|vp| {
                let p = vp.get("sourceProviderId").or_else(|| vp.get("providerId")).and_then(Value::as_str)?.trim();
                let m = vp
                    .get("sourceModelId")
                    .or_else(|| vp.get("modelId"))
                    .or_else(|| vp.get("model"))
                    .and_then(Value::as_str)?
                    .trim();
                (!p.is_empty() && !m.is_empty()).then(|| (p.to_owned(), m.to_owned()))
            })
            .or_else(|| {
                self.capability_store.get_bot_vision_model_authority(bot_id).ok().flatten().and_then(|v| {
                    let p = v.binding.source_provider_id.trim();
                    let m = v.binding.source_model_id.trim();
                    (!p.is_empty() && !m.is_empty()).then(|| (p.to_owned(), m.to_owned()))
                })
            });

        // 6. Live Bot subagent tool (strictly when subagents capability is granted; shares ONE
        //    60-minute clock across every helper call in this turn!).
        let subagents_granted = grant.get("subagents").and_then(Value::as_bool).unwrap_or(false)
            || policy_custom
                .is_some_and(|c| c.other_capability_ids.iter().any(|id| id == "subagents" || id.contains("subagent")));
        let revalidator = self.make_authority_revalidator(bot_id);
        let admission = build_durable_bot_admission(
            bot_id,
            &working_dir,
            &provider_id,
            &model_id,
            shell_enabled,
            bot_home_granted,
            policy.as_ref().map_or("custom", |p| p.access_mode.as_str()),
            Arc::clone(&revalidator),
        );
        let subagent_tool: Option<Arc<BotSubagentTool>> = if subagents_granted {
            let read_child_tools: Vec<AssembledChildTool> = admitted_specs
                .iter()
                .filter(|s| SUBAGENT_READ_TOOL_NAMES.contains(&s.name.as_str()))
                .map(|s| {
                    let spec = s.clone();
                    let adm = admission.clone();
                    AssembledChildTool {
                        name: spec.name.clone(),
                        label: spec.name.clone(),
                        description: spec.description.clone(),
                        parameters: aiden_json_to_serde(&spec.parameters),
                        execute: Arc::new(move |call_id: String, args| {
                            let spec = spec.clone();
                            let adm = adm.clone();
                            Box::pin(async move {
                                let out = execute_spec_tool_protected(
                                    &spec,
                                    &adm,
                                    &call_id,
                                    &args,
                                    &CancellationToken::new(),
                                )
                                .await?;
                                Ok(AgentToolResult { content: vec![Content::text(out)], ..AgentToolResult::default() })
                            })
                        }),
                    }
                })
                .collect();
            let stream_fn: Arc<dyn aiden_agent_core::StreamFn> = Arc::new(CliModelStreamFn::new(resolved.clone()));
            let reval_c = Arc::clone(&revalidator);
            let env_map: HashMap<String, String> = self.env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
            Some(Arc::new(create_bot_subagent_tool(
                Arc::clone(&self.clock),
                self.agent_dir.clone(),
                working_dir.clone(),
                provider_id.clone(),
                model_id.clone(),
                Some(resolved.model.clone()),
                Some(stream_fn),
                read_child_tools,
                move || reval_c(),
                env_map,
            )))
        } else {
            None
        };

        // 7. Approval gating configuration (MCP always asks; write/edit/shell ask when configured).
        let approval_required_all_writes = grant.get("approvalRequired").and_then(Value::as_bool).unwrap_or(false)
            || grant.get("writeApproval").and_then(Value::as_bool).unwrap_or(false)
            || grant.get("approvalMode").and_then(Value::as_str) == Some("ask")
            || bot.get("approvalRequired").and_then(Value::as_bool).unwrap_or(false)
            || bot.get("approvalMode").and_then(Value::as_str) == Some("ask");
        let approval_required_shell =
            approval_required_all_writes || grant.get("shellApproval").and_then(Value::as_bool).unwrap_or(false);
        let approval_tools: HashSet<String> = grant
            .get("approvalTools")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .unwrap_or_default();

        // Collect turn + session image attachments for vision tool & image-capable models.
        let mut all_attachments: Vec<Value> = Vec::new();
        if let Some(entries) = session.get("entries").and_then(Value::as_array) {
            for e in entries {
                if let Some(atts) = e.get("attachments").and_then(Value::as_array) {
                    all_attachments.extend(atts.iter().cloned());
                }
            }
        }
        if let Some(atts) = attachments {
            all_attachments.extend(atts.iter().cloned());
        }

        let messaging_can_send = self.global_bot_messaging_enabled()
            && bot
                .get("messagesOtherBots")
                .and_then(Value::as_bool)
                .or_else(|| bot.get("botMessaging").and_then(|bm| bm.get("send")).and_then(Value::as_bool))
                .unwrap_or(true);

        let executor = Arc::new(DurableBotToolExecutor {
            bot_id: bot_id.to_owned(),
            agent_dir: self.agent_dir.clone(),
            env: self.env.clone(),
            clock: Arc::clone(&self.clock),
            pending_approvals: Arc::clone(&self.pending_approvals),
            signals: self.signals.clone(),
            session_event_tx: self.session_event_tx.clone(),
            session_path: self.durable_session_path(bot_id),
            pauses: Arc::clone(&self.pauses),
            memory_file: self.bot_memory_file(bot_id),
            admitted_specs: admitted_specs.clone(),
            admitted_mcp: admitted_mcp.clone(),
            admitted_skills: admitted_skills.clone(),
            web_search_tool: web_search_tool.clone(),
            vision_grant: vision_grant.clone(),
            subagent_tool: subagent_tool.clone(),
            attachments: all_attachments,
            approval_required_all_writes,
            approval_required_shell,
            approval_tools,
            admission: admission.clone(),
        });

        // 8. Real sandboxed QuickJS `codemode` tool (`create_pi_codemode_tool`), offered ONLY when
        //    not explicitly disabled AND the Bot has at least one codemode-callable granted tool!
        let codemode_callable_count = admitted_specs.iter().filter(|s| bot_script_may_call(&s.name).is_ok()).count()
            + admitted_mcp.len()
            + usize::from(web_search_tool.is_some());
        let codemode_enabled =
            grant.get("codemode").and_then(Value::as_bool) != Some(false) && codemode_callable_count > 0;
        let codemode_tool: Option<Arc<dyn AgentTool>> = if codemode_enabled {
            Some(create_pi_codemode_tool(Arc::new(DurableBotCodemodeHost {
                executor: Arc::clone(&executor),
                cancel: cancel.clone(),
            })))
        } else {
            None
        };

        // 9. Build provider-agnostic `aiden_pi_ai::Tool` declarations strictly from admitted tools.
        let mut declared_tools: Vec<Tool> = Vec::new();
        for spec in &admitted_specs {
            declared_tools.push(Tool {
                name: spec.name.clone(),
                description: spec.description.clone(),
                parameters: spec.parameters.clone(),
                constrained_sampling: None,
            });
        }
        if let Some(ref cm) = codemode_tool {
            declared_tools.push(Tool {
                name: cm.name().to_owned(),
                description: cm.description().to_owned(),
                parameters: cm.parameters().clone(),
                constrained_sampling: None,
            });
        }
        if let Some(ref ws_tool) = web_search_tool {
            declared_tools.push(Tool {
                name: ws_tool.name.clone(),
                description: ws_tool.description.clone(),
                parameters: ws_tool.parameters.clone(),
                constrained_sampling: None,
            });
        }
        for (handle, _) in &admitted_mcp {
            declared_tools.push(Tool {
                name: handle.name.clone(),
                description: handle.remote_descriptor.description.clone().unwrap_or_else(|| handle.label.clone()),
                parameters: serde_to_aiden_json(&handle.parameters),
                constrained_sampling: None,
            });
        }
        for skill in &admitted_skills {
            declared_tools.push(Tool {
                name: skill.tool_name.clone(),
                description: format!("{}: {}", skill.label, skill.description),
                parameters: aiden_json::json!({ "type": "object", "properties": {} }),
                constrained_sampling: None,
            });
        }
        if vision_grant.is_some() {
            declared_tools.push(Tool {
                name: "analyze_image".to_owned(),
                description: "Analyze an image attachment from this Bot conversation using the granted vision model."
                    .to_owned(),
                parameters: aiden_json::json!({
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string" },
                        "attachmentIndex": { "type": "integer", "minimum": 0 }
                    },
                    "required": ["prompt"]
                }),
                constrained_sampling: None,
            });
        }
        if subagent_tool.is_some() {
            declared_tools.push(Tool {
                name: "subagents".to_owned(),
                description: "Delegate a read-only investigation helper sharing this turn's 60-minute budget."
                    .to_owned(),
                parameters: aiden_json::json!({
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string" },
                        "task": { "type": "string" }
                    }
                }),
                constrained_sampling: None,
            });
        }
        declared_tools.push(Tool {
            name: "bot_memory".to_owned(),
            description: "View or update this Bot's durable markdown memory.".to_owned(),
            parameters: aiden_json::json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["view", "write"] },
                    "content": { "type": "string" }
                },
                "required": ["action"]
            }),
            constrained_sampling: None,
        });
        declared_tools.push(Tool {
            name: "bot_recall".to_owned(),
            description: "Search this Bot's durable memory.".to_owned(),
            parameters: aiden_json::json!({
                "type": "object",
                "properties": { "query": { "type": "string" } },
                "required": ["query"]
            }),
            constrained_sampling: None,
        });
        if messaging_can_send {
            declared_tools.push(Tool {
                name: "message_bot".to_owned(),
                description: "Send a message to another Bot.".to_owned(),
                parameters: aiden_json::json!({
                    "type": "object",
                    "properties": {
                        "toBotId": { "type": "string" },
                        "text": { "type": "string" }
                    },
                    "required": ["toBotId", "text"]
                }),
                constrained_sampling: None,
            });
        }

        // 10. Reconstruct full conversation history (preserving user, assistant + toolCalls, and
        //     toolResult entries!) for multi-provider `aiden_pi_ai::Context`.
        let mut system_parts = Vec::new();
        if !instructions.trim().is_empty() {
            system_parts.push(instructions.trim().to_owned());
        }
        if !memory_text.trim().is_empty() {
            system_parts.push(format!("Bot memory:\n{}", memory_text.trim()));
        }
        if !locations.is_empty() {
            system_parts.push(format!(
                "Working directory: {}. Use only the offered tools within their granted locations.",
                working_dir.display()
            ));
        }
        let system_prompt = (!system_parts.is_empty()).then(|| system_parts.join("\n\n"));

        let supports_images = resolved.model.input.iter().any(|i| i == "image");
        let mut messages: Vec<Message> = Vec::new();
        if let Some(entries) = session.get("entries").and_then(Value::as_array) {
            for e in entries {
                if let Some(msg) =
                    session_entry_to_pi_message(e, &provider_id, &model_id, &resolved.model.api, supports_images)
                {
                    messages.push(msg);
                }
            }
        }
        let now_f64 = self.clock.now_ms() as f64;
        messages.push(build_user_pi_message(user_text, attachments, supports_images, now_f64));

        // 11. Run multi-provider agent turn loop via `ResolvedCliRuntime::stream_simple` (supports
        //     OpenAI Completions, OpenAI Responses, Anthropic Messages, Google, and OAuth/Codex!),
        //     recording spending after EVERY request and usage for the entire turn!
        let mut produced: Vec<AssistantMessage> = Vec::new();
        let mut turn_entries: Vec<Value> = Vec::new();
        let mut final_text = String::new();

        let turn_result: Result<DurableTurnOutcome, DurableTurnError> = async {
            for _round in 0..16 {
                if cancel.is_cancelled() {
                    return Err("Bot turn interrupted.".to_owned().into());
                }
                // Re-verify authority & spending BEFORE every provider request!
                let _ = self.verify_bot_authority(bot_id)?;
                if self.is_paused(bot_id)? {
                    return Err(format!("paused_by_person: Bot {bot_id} is paused.").into());
                }
                if let Some(refusal) = self.spending.refusal(bot_id, bot_name, run_id_for_spend)? {
                    return Err(refusal.into());
                }

                // Resolve fresh credentials/runtime for this round (handles live OAuth refresh).
                let (_, _, round_resolved) = self.resolve_bound_bot_model(bot_id, bot)?;
                let context = Context {
                    system_prompt: system_prompt.clone(),
                    messages: messages.clone(),
                    tools: (!declared_tools.is_empty()).then(|| declared_tools.clone()),
                };
                let opts =
                    SimpleStreamOptions { api_key: round_resolved.api_key.clone(), ..SimpleStreamOptions::default() };
                let abort = AbortHandle::new();
                let abort_c = abort.clone();
                let cancel_req = cancel.clone();
                let cancel_watch = tokio::spawn(async move {
                    cancel_req.cancelled().await;
                    abort_c.abort();
                });
                let model_for_cost = round_resolved.model.clone();
                let msg = tokio::task::spawn_blocking(move || {
                    round_resolved.stream_simple(&context, &opts, abort, None, None)
                })
                .await
                .map_err(|e| e.to_string())??;
                cancel_watch.abort();
                produced.push(msg.clone());

                // Record spending after EVERY completed provider request!
                let cost_usd = compute_bot_message_cost_usd(&msg, &model_for_cost);
                if msg.stop_reason != StopReason::Aborted {
                    self.spending.record_request(
                        bot_id,
                        run_id_for_spend,
                        cost_usd,
                        is_local_model,
                        auth_type.as_deref(),
                    )?;
                }

                if msg.stop_reason == StopReason::Aborted || cancel.is_cancelled() {
                    return Err("Bot turn interrupted.".to_owned().into());
                }
                if msg.stop_reason == StopReason::Error {
                    return Err(msg.error_message.unwrap_or_else(|| "Bot model request failed.".to_owned()).into());
                }

                let mut round_text = String::new();
                let mut calls: Vec<ToolCall> = Vec::new();
                let mut thinking_blocks: Vec<Value> = Vec::new();
                for block in &msg.content {
                    match block {
                        Content::Text(tb) if !tb.text.is_empty() => {
                            if !round_text.is_empty() {
                                round_text.push('\n');
                            }
                            round_text.push_str(&tb.text);
                        }
                        Content::Thinking(th) => {
                            let mut th_obj = Map::new();
                            th_obj.insert("thinking".to_owned(), Value::String(th.thinking.clone()));
                            if let Some(ref sig) = th.thinking_signature {
                                th_obj.insert("thinkingSignature".to_owned(), Value::String(sig.clone()));
                            }
                            if let Some(redacted) = th.redacted {
                                th_obj.insert("redacted".to_owned(), Value::Bool(redacted));
                            }
                            thinking_blocks.push(Value::Object(th_obj));
                        }
                        Content::ToolCall(tc) => calls.push(tc.clone()),
                        _ => {}
                    }
                }
                if !round_text.is_empty() {
                    if !final_text.is_empty() {
                        final_text.push('\n');
                    }
                    final_text.push_str(&round_text);
                }

                let entry_ts = self.clock.now_ms();
                let mut assistant_entry = json!({
                    "id": format!("msg_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..12]),
                    "role": "assistant",
                    "content": round_text,
                    "createdAt": entry_ts,
                });
                if let Some(aobj) = assistant_entry.as_object_mut() {
                    if !msg.content.is_empty()
                        && let Ok(serialized_blocks) = serde_json::to_value(&msg.content)
                    {
                        aobj.insert("contentBlocks".to_owned(), serialized_blocks);
                    }
                    if !thinking_blocks.is_empty() {
                        aobj.insert("thinkingBlocks".to_owned(), Value::Array(thinking_blocks));
                    }
                    if !calls.is_empty() {
                        let calls_val: Vec<Value> = calls
                            .iter()
                            .map(|tc| {
                                let mut tc_obj = Map::new();
                                tc_obj.insert("id".to_owned(), Value::String(tc.id.clone()));
                                tc_obj.insert("name".to_owned(), Value::String(tc.name.clone()));
                                tc_obj.insert(
                                    "arguments".to_owned(),
                                    aiden_json_to_serde(&aiden_json::Value::Object(tc.arguments.clone())),
                                );
                                if let Some(ref sig) = tc.thought_signature {
                                    tc_obj.insert("thoughtSignature".to_owned(), Value::String(sig.clone()));
                                }
                                if let Some(ref ns) = tc.namespace {
                                    tc_obj.insert("namespace".to_owned(), Value::String(ns.clone()));
                                }
                                Value::Object(tc_obj)
                            })
                            .collect();
                        aobj.insert("toolCalls".to_owned(), Value::Array(calls_val));
                    }
                }
                turn_entries.push(assistant_entry);
                messages.push(Message::Assistant(msg));

                if calls.is_empty() {
                    return Ok(DurableTurnOutcome { reply_text: final_text, turn_entries });
                }

                for tc in calls {
                    if cancel.is_cancelled() {
                        return Err("Bot turn interrupted.".to_owned().into());
                    }
                    let parsed_args = aiden_json_to_serde(&aiden_json::Value::Object(tc.arguments.clone()));
                    let (output, is_error) = if tc.name == "codemode" {
                        if let Some(ref cm) = codemode_tool {
                            (revalidator)()?;
                            let sig = CancelSignal::new();
                            let sig_c = sig.clone();
                            let cancel_c = cancel.clone();
                            let w = tokio::spawn(async move {
                                cancel_c.cancelled().await;
                                sig_c.cancel();
                            });
                            let res = cm.execute(&tc.id, tc.arguments.clone(), sig, ToolUpdates::new()).await;
                            w.abort();
                            match res {
                                Ok(r) => (r.first_text().unwrap_or("").to_owned(), r.is_error.unwrap_or(false)),
                                Err(e) => (format!("Error: {}", e.0), true),
                            }
                        } else {
                            ("Error: Tool codemode is not granted to this Bot.".to_owned(), true)
                        }
                    } else if tc.name == "message_bot" {
                        if !messaging_can_send {
                            ("Error: Tool message_bot is not granted to this Bot.".to_owned(), true)
                        } else {
                            (revalidator)()?;
                            let to = parsed_args
                                .get("toBotId")
                                .or_else(|| parsed_args.get("bot"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let msg_txt = parsed_args
                                .get("text")
                                .or_else(|| parsed_args.get("message"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            match self.send_bot_message(bot_id, to, msg_txt, chain_depth, true).await {
                                Ok(v) => {
                                    let reply_body = v
                                        .get("reply")
                                        .and_then(|r| r.get("reply"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    (format!("<bot_reply from=\"{to}\">{reply_body}</bot_reply>"), false)
                                }
                                Err(e) => (format!("Error: {e}"), true),
                            }
                        }
                    } else {
                        match executor.execute_tool(&tc.id, &tc.name, &parsed_args, false, cancel).await {
                            Ok((text, err_flag)) => (text, err_flag),
                            Err(e) => {
                                if cancel.is_cancelled() {
                                    return Err(e.into());
                                }
                                (format!("Error: {e}"), true)
                            }
                        }
                    };

                    let tr_ts = self.clock.now_ms();
                    turn_entries.push(json!({
                        "id": format!("msg_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..12]),
                        "role": "toolResult",
                        "toolCallId": tc.id,
                        "toolName": tc.name,
                        "content": output,
                        "isError": is_error,
                        "createdAt": tr_ts,
                    }));
                    messages.push(Message::ToolResult(ToolResultMessage {
                        tool_call_id: tc.id,
                        tool_name: tc.name,
                        content: vec![Content::text(output)],
                        details: None,
                        is_error,
                        timestamp: tr_ts as f64,
                    }));
                }
            }
            Err(DurableTurnError {
                message: "Bot turn exceeded tool-round limit (16 rounds).".to_owned(),
                partial_entries: turn_entries,
            })
        }
        .await;

        mcp_pool.close().await;

        // Always record usage for every model request made during this durable Bot turn!
        if !produced.is_empty() {
            let dir = self.agent_dir.clone();
            let _ignored = tokio::task::spawn_blocking(move || record_usages(&dir, "chat", &produced)).await;
        }

        turn_result
    }

    async fn stop_bot_active_turns(&self, bot_id: &str) -> Option<String> {
        let interrupted = if let Some(active) = self.active_durable_turns.lock().await.get(bot_id) {
            active.cancel.cancel();
            Some(active.submission_id.clone())
        } else {
            None
        };
        if let Ok(chats) = self.chat_store.list(None) {
            let bot_chat_ids: Vec<String> = chats
                .iter()
                .filter(|c| c.get("botId").and_then(aiden_json::Value::as_str) == Some(bot_id))
                .filter_map(|c| c.get("id").and_then(aiden_json::Value::as_str).map(str::to_owned))
                .collect();
            for cid in &bot_chat_ids {
                self.daemon_chats.cancel_chat(cid, "user_stop").await;
            }
            for cid in &bot_chat_ids {
                let _ = self.daemon_chats.wait_for_chat_idle(cid).await;
            }
        }
        interrupted
    }

    /// Builds a [`DaemonBotRuntime`] for legacy Bot chat turns on [`DaemonChats`].
    pub fn daemon_bot_runtime(self: &Arc<Self>) -> DaemonBotRuntime {
        let bots = Arc::clone(self);
        DaemonBotRuntime {
            managed_workspace_id: "bot-workspace".to_owned(),
            instructions: String::new(),
            tools: Vec::new(),
            revalidate_before_effect: Arc::new(move || {
                let bots = Arc::clone(&bots);
                Box::pin(async move {
                    if !bots.is_notice_acknowledged() {
                        return Err("Bot access notice must be acknowledged (`aiden bots acknowledge`).".to_owned());
                    }
                    bots.assert_legacy_chat_allowed()
                })
            }),
        }
    }

    fn bot_routine_executor(self: &Arc<Self>) -> CliBotRoutineExecutorFn {
        let bots = Arc::clone(self);
        Arc::new(
            move |task: ScheduledTask,
                  run_id: Option<String>,
                  trigger: ScheduledRunTrigger,
                  cancel: CancellationToken| {
                let bots = Arc::clone(&bots);
                Box::pin(async move {
                    let started_at = SystemClock::new().now_ms();
                    let by_hand = matches!(trigger, ScheduledRunTrigger::Manual { .. });
                    let rid = run_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                    let Some(bot_id) = task.bot_id.as_deref() else {
                        return Err("Routine task is missing botId.".to_owned());
                    };
                    let prompt_text = task.prompt.as_deref().unwrap_or("");
                    let outcome = if bots.is_durable_enabled() {
                        bots.send_durable_turn(bot_id, prompt_text, Some(&rid), Some(cancel))
                            .await
                            .map(|val| val.get("reply").and_then(Value::as_str).unwrap_or("").to_owned())
                    } else {
                        bots.run_default_bot_routine_turn(bot_id, &task, prompt_text, cancel).await
                    };
                    let finished_at = SystemClock::new().now_ms();
                    match outcome {
                        Ok(reply) => Ok(ScheduledRun {
                            id: rid,
                            task_id: task.id,
                            started_at,
                            finished_at,
                            result: ScheduledRunResult::Success,
                            output: reply,
                            error: None,
                            chat_id: None,
                            cancelled: None,
                            skip_reason: None,
                            by_hand: by_hand.then_some(true),
                        }),
                        Err(err) => Ok(ScheduledRun {
                            id: rid,
                            task_id: task.id,
                            started_at,
                            finished_at,
                            result: ScheduledRunResult::Error,
                            output: String::new(),
                            error: Some(err),
                            chat_id: None,
                            cancelled: None,
                            skip_reason: None,
                            by_hand: by_hand.then_some(true),
                        }),
                    }
                })
            },
        )
    }

    async fn run_default_bot_routine_turn(
        &self,
        bot_id: &str,
        task: &ScheduledTask,
        prompt_text: &str,
        cancel: CancellationToken,
    ) -> Result<String, String> {
        if self.is_paused(bot_id)? {
            return Err(format!("Bot {bot_id} is paused."));
        }
        let bot = self.get_bot(bot_id)?.ok_or_else(|| format!("Bot {bot_id} not found."))?;
        let bot_name = bot.get("name").and_then(Value::as_str).unwrap_or("Bot");
        let bot_instructions = bot.get("instructions").and_then(Value::as_str).unwrap_or("");
        let runtime = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone())?;
        let (provider_id, model_id) = match (
            task.provider_id
                .as_deref()
                .or_else(|| bot.get("providerId").and_then(Value::as_str))
                .filter(|s| !s.trim().is_empty()),
            task.model.as_deref().or_else(|| bot.get("model").and_then(Value::as_str)).filter(|s| !s.trim().is_empty()),
        ) {
            (Some(p), Some(m)) => (p.to_owned(), m.to_owned()),
            _ => runtime
                .list_available_providers()
                .into_iter()
                .find_map(|p| p.models.first().cloned().map(|m| (p.id, m)))
                .ok_or_else(|| "No provider model is configured for Bot routine execution.".to_owned())?,
        };
        let resolved = runtime.resolve_runtime_from_context(&provider_id, &model_id)?;
        let system_prompt = format!("You are {bot_name}.\n\n{bot_instructions}");
        let context = aiden_pi_ai::types::Context {
            system_prompt: Some(system_prompt),
            messages: vec![aiden_pi_ai::types::Message::User(aiden_pi_ai::types::UserMessage {
                content: aiden_pi_ai::types::MessageContent::Text(prompt_text.to_owned()),
                timestamp: SystemClock::new().now_ms() as f64,
            })],
            tools: None,
        };
        let opts = aiden_pi_ai::types::SimpleStreamOptions {
            api_key: resolved.resolved_api_key()?,
            ..aiden_pi_ai::types::SimpleStreamOptions::default()
        };
        let abort = aiden_pi_ai::AbortHandle::new();
        let abort_c = abort.clone();
        let watch = tokio::spawn(async move {
            cancel.cancelled().await;
            abort_c.abort();
        });
        let msg = tokio::task::spawn_blocking(move || resolved.stream_simple(&context, &opts, abort, None, None))
            .await
            .map_err(|e| e.to_string())??;
        watch.abort();
        if msg.stop_reason == aiden_pi_ai::types::StopReason::Error
            || msg.stop_reason == aiden_pi_ai::types::StopReason::Aborted
        {
            return Err(msg.error_message.unwrap_or_else(|| "Bot routine failed.".to_owned()));
        }
        let text: String = msg
            .content
            .iter()
            .filter_map(|c| match c {
                aiden_pi_ai::types::Content::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect();
        Ok(text)
    }

    fn chat_bots_port(self: &Arc<Self>) -> ChatBots {
        let bots_exists = Arc::clone(self);
        let bots_auth = Arc::clone(self);
        let bots_preflight = Arc::clone(self);
        let bots_durable = Arc::clone(self);
        let pauses = Arc::clone(&self.pauses);
        let chats_lookup = Arc::clone(&self.chat_store);
        ChatBots {
            exists: Some(Arc::new(move |bot_id: &str| {
                bots_exists.bot_store.get(bot_id).map(|b| b.is_some()).map_err(|e| HostError::msg(e.to_string()))
            })),
            audience: Some(Arc::new(|_device_id: &str| CLI_BOT_OWNER_AUDIENCE_ID.to_owned())),
            durable_sessions: Some(Arc::new(move || bots_durable.assert_legacy_chat_allowed().is_err())),
            paused: Some(Arc::new(move |bot_id: String| {
                let pauses = Arc::clone(&pauses);
                Box::pin(
                    async move { pauses.get(&bot_id).map(|r| r.is_some()).map_err(|e| HostError::msg(e.to_string())) },
                )
            })),
            bot_of_chat: Some(Arc::new(move |chat_id: String| {
                let store = Arc::clone(&chats_lookup);
                Box::pin(async move {
                    let chat = store.get(&chat_id).map_err(|e| HostError::msg(e.to_string()))?;
                    Ok(chat.and_then(|c| c.get("botId").and_then(aiden_json::Value::as_str).map(str::to_owned)))
                })
            })),
            retained_authorizer: Some(Arc::new(move |req: RetainedBotChatRequest| {
                let bots = Arc::clone(&bots_auth);
                Box::pin(async move {
                    if !bots.is_notice_acknowledged() {
                        return Ok(false);
                    }
                    if req.access == ChatAccess::Write && bots.assert_legacy_chat_allowed().is_err() {
                        return Ok(false);
                    }
                    let bot_exists = bots.bot_store.get(&req.bot_id).ok().flatten().is_some();
                    Ok(bot_exists)
                })
            })),
            turn_preflight: Some(Arc::new(move |req: BotTurnAuthorityRequest| {
                let bots = Arc::clone(&bots_preflight);
                Box::pin(async move {
                    if !bots.is_notice_acknowledged() || bots.assert_legacy_chat_allowed().is_err() {
                        return Ok(false);
                    }
                    if bots.is_paused(&req.bot_id).unwrap_or(true) {
                        return Ok(false);
                    }
                    Ok(true)
                })
            })),
            ..ChatBots::default()
        }
    }

    fn remote_bot_service(
        self: &Arc<Self>,
        clock: Arc<dyn aiden_core::Clock>,
        random: Arc<dyn aiden_remote_crypto::RandomSource>,
    ) -> Result<Arc<AidenRemoteBotService>, String> {
        let ledger = IdempotencyLedger::new(
            None,
            LedgerOptions::new(
                Arc::new(move || clock.now_ms()),
                Arc::new(move || format!("op_{}", random.bytes(24).map(|b| b64url(&b)).unwrap_or_default())),
            ),
        )
        .map_err(|e| format!("{e:?}"))?;
        let port = Arc::new(CliRemoteBotPort {
            app: self.application.clone(),
            chats: Arc::clone(&self.chat_store),
            initialized: OnceCell::new(),
        });
        struct CliBotMessagingSwitch(Arc<CliBots>);
        impl BotMessagingSwitch for CliBotMessagingSwitch {
            fn enabled(&self) -> BoxFut<'_, HostResult<bool>> {
                Box::pin(async move { Ok(self.0.global_bot_messaging_enabled()) })
            }
            fn set_enabled(&self, value: bool) -> BoxFut<'_, HostResult<bool>> {
                Box::pin(async move {
                    self.0.set_global_bot_messaging(value).map_err(HostError::msg)?;
                    Ok(value)
                })
            }
        }
        let mut options = BotServiceOptions::new(port);
        options.idempotency = Some(ledger);
        options.messaging = Some(Arc::new(CliBotMessagingSwitch(Arc::clone(self))));
        Ok(Arc::new(AidenRemoteBotService::new(options)))
    }

    fn remote_bot_sessions(self: &Arc<Self>) -> Arc<dyn RemoteBotSessionHost> {
        Arc::new(CliRemoteBotSessionHost { bots: Arc::clone(self) })
    }

    /// Stops all active durable Bot turns, pending approvals, and SSE streams.
    pub async fn stop(&self) {
        let turns: Vec<ActiveDurableTurn> = self.active_durable_turns.lock().await.drain().map(|(_, t)| t).collect();
        for t in turns {
            t.cancel.cancel();
        }
        let sse_cancels: Vec<CancellationToken> = self
            .device_sse_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .flat_map(|(_, v)| v)
            .collect();
        for tok in sse_cancels {
            tok.cancel();
        }
        let approvals: Vec<PendingBotApproval> =
            self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner).drain().map(|(_, v)| v).collect();
        for pending in approvals {
            if let Some(tx) = pending.responder.lock().unwrap_or_else(PoisonError::into_inner).take() {
                let _ignored = tx.send(false);
            }
        }
        self.inventory_leases
            .invalidate(aiden_bots::runtime_inventory_lease::BotRuntimeInventoryMutation::InventoryChanged);
    }

    /// Executes a `bots <subcommand>` control operation.
    pub async fn command(&self, args: &[String]) -> Result<Value, String> {
        let action = args.first().map_or("list", String::as_str);
        let id = args.get(1).map(String::as_str);
        let input_arg = args.get(2).map(String::as_str);
        let audience_id = CLI_BOT_OWNER_AUDIENCE_ID;
        self.ensure_init().await?;
        match action {
            "enable-durable" => self.enable_durable().await,
            "session" => {
                if !self.is_durable_enabled() {
                    return Err("Run bots enable-durable, then restart the daemon.".to_owned());
                }
                let Some(bot_id) = id.filter(|s| !s.is_empty()) else {
                    return Err("Usage: bots session <bot-id>".to_owned());
                };
                self.durable_session_snapshot(bot_id).await
            }
            "send" => {
                if !self.is_durable_enabled() {
                    return Err("Usage: bots send <bot-id> <JSON file with text and requestId>".to_owned());
                }
                let Some(bot_id) = id.filter(|s| !s.is_empty()) else {
                    return Err("Usage: bots send <bot-id> <JSON file with text and requestId>".to_owned());
                };
                let raw: Value =
                    require_json_file(input_arg, "Usage: bots send <bot-id> <JSON file with text and requestId>")?;
                let obj = raw.as_object().ok_or_else(|| "Bot send payload must be a JSON object.".to_owned())?;
                for key in obj.keys() {
                    if !matches!(key.as_str(), "text" | "requestId" | "attachments") {
                        return Err(format!("Bot send payload contains unsupported fields ({key})."));
                    }
                }
                let text = obj
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "Bot send requires non-empty text.".to_owned())?;
                let request_id = obj.get("requestId").and_then(Value::as_str);
                if let Some(rid) = request_id
                    && (rid.starts_with("routine:") || rid.starts_with("botreply:"))
                {
                    return Err("Reserved request id prefix is not allowed for CLI bots send.".to_owned());
                }
                let attachments = obj.get("attachments").and_then(Value::as_array).cloned();
                self.send_durable(bot_id, text, request_id, attachments).await
            }
            "resume" => {
                if !self.is_durable_enabled() {
                    return Err("Provide a Bot id and request UUID.".to_owned());
                }
                let (Some(bot_id), Some(req_id)) = (id.filter(|s| !s.is_empty()), input_arg.filter(|s| !s.is_empty()))
                else {
                    return Err("Provide a Bot id and request UUID.".to_owned());
                };
                self.resume_durable(bot_id, Some(req_id)).await
            }
            "dismiss" => {
                if !self.is_durable_enabled() {
                    return Err("Provide a Bot id and request UUID.".to_owned());
                }
                let (Some(bot_id), Some(req_id)) = (id.filter(|s| !s.is_empty()), input_arg.filter(|s| !s.is_empty()))
                else {
                    return Err("Provide a Bot id and request UUID.".to_owned());
                };
                self.dismiss_durable(bot_id, Some(req_id)).await
            }
            "stop" => {
                if !self.is_durable_enabled() {
                    return Err("Durable sessions are not enabled.".to_owned());
                }
                let Some(bot_id) = id.filter(|s| !s.is_empty()) else {
                    return Err("Usage: bots stop <bot-id>".to_owned());
                };
                let _ = self.stop_bot_active_turns(bot_id).await;
                Ok(json!({ "botId": bot_id, "stopped": true }))
            }
            "delete" => {
                if !self.is_durable_enabled() {
                    return Err("Durable sessions are not enabled.".to_owned());
                }
                let Some(bot_id) = id.filter(|s| !s.is_empty()) else {
                    return Err("Usage: bots delete <bot-id>".to_owned());
                };
                self.delete_bot(bot_id).await?;
                Ok(json!({ "botId": bot_id, "deleted": true }))
            }
            "approvals" => {
                let guard = self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner);
                let items: Vec<Value> = guard
                    .values()
                    .filter(|p| id.is_none_or(|bid| p.bot_id == bid))
                    .map(|p| {
                        json!({
                            "waitId": p.wait_id,
                            "botId": p.bot_id,
                            "summary": p.summary,
                            "createdAt": p.created_at,
                        })
                    })
                    .collect();
                if let Some(bot_id) = id.filter(|s| !s.is_empty()) {
                    Ok(json!({ "botId": bot_id, "pending": items }))
                } else {
                    Ok(Value::Array(items))
                }
            }
            "approve" => {
                if !self.is_durable_enabled() {
                    return Err("Usage: bots approve <wait-id> allow|deny".to_owned());
                }
                let Some(wait_id) = id.filter(|s| !s.is_empty()) else {
                    return Err("Usage: bots approve <wait-id> allow|deny".to_owned());
                };
                let allow = match input_arg {
                    Some("allow") => true,
                    Some("deny") => false,
                    _ => return Err("Usage: bots approve <wait-id> allow|deny".to_owned()),
                };
                let pending = self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner).remove(wait_id);
                let Some(item) = pending else {
                    return Err(format!("No pending Bot approval with id {wait_id}."));
                };
                if let Some(tx) = item.responder.lock().unwrap_or_else(PoisonError::into_inner).take() {
                    let _ignored = tx.send(allow);
                }
                Ok(json!({ "waitId": wait_id, "decision": if allow { "allow" } else { "deny" } }))
            }
            "list" => {
                let list = self.list_bots()?;
                Ok(Value::Array(list))
            }
            "get" => {
                let Some(bot_id) = id.filter(|s| !s.is_empty()) else {
                    return Err("Usage: bots get <bot-id>".to_owned());
                };
                Ok(self.get_bot(bot_id)?.unwrap_or(Value::Null))
            }
            "catalog" => {
                let app = self.application.clone();
                let bot_id = id.map(str::to_owned);
                let cat = tokio::task::spawn_blocking(move || app.capability_catalog(audience_id, bot_id.as_deref()))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                serde_json::to_value(cat).map_err(|e| e.to_string())
            }
            "notice" => {
                let cap = Arc::clone(&self.capability_store);
                let status = tokio::task::spawn_blocking(move || cap.notice_status(audience_id))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                Ok(status.to_value())
            }
            "acknowledge" => {
                let Some(arg) = id.filter(|s| !s.is_empty()) else {
                    return Err("Usage: bots acknowledge acknowledge|keep-review-first|<JSON>".to_owned());
                };
                let (decision, cap_decision) = match arg {
                    "acknowledge" | "continue_full" | "acknowledged" => {
                        ("acknowledged".to_owned(), "continue_full".to_owned())
                    }
                    "keep-review-first" | "keep_review_first" | "customize_first" => {
                        ("keep_review_first".to_owned(), "customize_first".to_owned())
                    }
                    raw_json => {
                        let parsed: Value = serde_json::from_str(raw_json).map_err(|_| {
                            "Argument is not valid JSON. Usage: bots acknowledge acknowledge|keep-review-first|<JSON>"
                                .to_owned()
                        })?;
                        match parsed.get("decision").and_then(Value::as_str) {
                            Some("keep_review_first" | "keep-review-first" | "customize_first") => {
                                ("keep_review_first".to_owned(), "customize_first".to_owned())
                            }
                            _ => ("acknowledged".to_owned(), "continue_full".to_owned()),
                        }
                    }
                };
                let ack_bool = decision == "acknowledged";
                let _ = self.acknowledge_notice(ack_bool)?;
                let cap = Arc::clone(&self.capability_store);
                let keep_review = decision == "keep_review_first";
                let ack = json!({
                    "version": BOT_FULL_ACCESS_NOTICE_VERSION,
                    "decision": cap_decision,
                    "confirmedForeground": true,
                });
                let status =
                    tokio::task::spawn_blocking(move || cap.acknowledge_notice(audience_id, &ack, None, keep_review))
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())?;
                Ok(status.to_value())
            }
            "create" => {
                let raw: Value = require_json_file(id, "Usage: bots create <JSON file with bot and optional access>")?;
                if let Some(bot_val) = raw.get("bot").cloned() {
                    let bot: BotCreateInput =
                        serde_json::from_value(bot_val).map_err(|e| format!("Invalid Bot configuration: {e}"))?;
                    let access = raw.get("access").map(parse_bot_access_update_value).transpose()?;
                    let app = self.application.clone();
                    let created = tokio::task::spawn_blocking(move || {
                        app.create_bot(CreateBotApplicationInput {
                            audience_id: audience_id.to_owned(),
                            bot_id: None,
                            bot,
                            preset_id: None,
                            source: None,
                            access,
                            grant_full_web_search: false,
                        })
                    })
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                    // Persist explicit provider/model metadata if supplied alongside `bot`.
                    if let Some(bot_obj) = raw.get("bot").and_then(Value::as_object) {
                        let mut meta = read_json::<Value>(&self.bot_meta_file())?.unwrap_or_else(|| json!({}));
                        let mut extra = Map::new();
                        if let Some(p) = bot_obj.get("providerId").or_else(|| bot_obj.get("provider")) {
                            extra.insert("providerId".to_owned(), p.clone());
                        }
                        if let Some(m) = bot_obj.get("model") {
                            extra.insert("model".to_owned(), m.clone());
                        }
                        if !extra.is_empty()
                            && let Some(mobj) = meta.as_object_mut()
                        {
                            mobj.insert(created.id.clone(), Value::Object(extra));
                            let _ignored = atomic_json(&self.bot_meta_file(), &meta);
                        }
                    }
                    serde_json::to_value(created).map_err(|e| e.to_string())
                } else {
                    self.create_bot(&raw).await
                }
            }
            "update" => {
                let update: BotUpdateInput = require_json_file(id, "Usage: bots update <JSON file>")?;
                let app = self.application.clone();
                let updated = tokio::task::spawn_blocking(move || app.update_bot(&update))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                serde_json::to_value(updated).map_err(|e| e.to_string())
            }
            "access" => {
                let Some(bot_id) = id.filter(|s| !s.is_empty()).map(str::to_owned) else {
                    return Err("Usage: bots access <bot-id> [JSON file]".to_owned());
                };
                if let Some(file) = input_arg {
                    let raw: Value = require_json_file(Some(file), "Usage: bots access <bot-id> <JSON file>")?;
                    let expected_revision = raw
                        .get("expectedRevision")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "expectedRevision is required.".to_owned())?
                        .to_owned();
                    let access_val = raw.get("access").ok_or_else(|| "access object is required.".to_owned())?;
                    let access = parse_bot_access_update_value(access_val)?;
                    let app = self.application.clone();
                    let updated = tokio::task::spawn_blocking(move || {
                        app.update_bot_access(&UpdateBotAccessInput {
                            audience_id: audience_id.to_owned(),
                            bot_id,
                            expected_revision,
                            access,
                            refuse_drifted_grants: None,
                            no_wider_than_full: false,
                        })
                    })
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                    serde_json::to_value(updated).map_err(|e| e.to_string())
                } else {
                    let app = self.application.clone();
                    let view = tokio::task::spawn_blocking(move || app.bot_access(&bot_id))
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())?;
                    serde_json::to_value(view).map_err(|e| e.to_string())
                }
            }
            "chat" => {
                let Some(bot_id) = id.filter(|s| !s.is_empty()).map(str::to_owned) else {
                    return Err("Usage: bots chat <bot-id> <JSON file>".to_owned());
                };
                let raw: Value = require_json_file(input_arg, "Usage: bots chat <bot-id> <JSON file>")?;
                let provider_id = raw.get("providerId").and_then(Value::as_str).map(str::to_owned);
                let model = raw.get("model").and_then(Value::as_str).map(str::to_owned);
                let app = self.application.clone();
                let chat = tokio::task::spawn_blocking(move || {
                    app.create_chat(&CreateBotChatInput {
                        audience_id: audience_id.to_owned(),
                        bot_id,
                        provider_id,
                        model,
                        chat_id: None,
                        assert_current: None,
                    })
                })
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
                serde_json::to_value(chat).map_err(|e| e.to_string())
            }
            "chat-access" => {
                let raw: Value = require_json_file(id, "Usage: bots chat-access <JSON file>")?;
                let bot_id =
                    raw.get("botId").and_then(Value::as_str).ok_or_else(|| "botId is required.".to_owned())?.to_owned();
                let chat_id = raw
                    .get("chatId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "chatId is required.".to_owned())?
                    .to_owned();
                let expected_revision = raw
                    .get("expectedRevision")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "expectedRevision is required.".to_owned())?
                    .to_owned();
                let access: AppChatAccessUpdate =
                    serde_json::from_value(raw.get("access").cloned().ok_or_else(|| "access is required.".to_owned())?)
                        .map_err(|e| format!("Invalid chat access update: {e}"))?;
                let app = self.application.clone();
                let updated = tokio::task::spawn_blocking(move || {
                    app.update_chat_access(audience_id, &bot_id, &chat_id, &expected_revision, &access)
                })
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
                serde_json::to_value(updated).map_err(|e| e.to_string())
            }
            "pause" => {
                let Some(bot_id) = id.filter(|s| !s.is_empty()) else {
                    return Err("Usage: bots pause <bot-id>".to_owned());
                };
                self.pause_bot(bot_id, BotPauseOrigin::Cli).await
            }
            "unpause" => {
                let Some(bot_id) = id.filter(|s| !s.is_empty()) else {
                    return Err("Usage: bots unpause <bot-id>".to_owned());
                };
                self.unpause_bot(bot_id).await
            }
            _ => Err(
                "Usage: bots list|get|catalog|notice|acknowledge|create|update|access|chat|chat-access|pause|unpause|enable-durable|session|send|resume|dismiss|stop|delete|approvals|approve"
                    .to_owned(),
            ),
        }
    }
}

struct CliBotSessionSseCursor {
    bot_id: String,
    initial: Option<String>,
    pending: Vec<String>,
    rx: tokio::sync::broadcast::Receiver<(String, Value)>,
    cancel: CancellationToken,
    closed: bool,
}

impl SseCursor for CliBotSessionSseCursor {
    fn pull(&mut self) -> Pull {
        if self.closed || self.cancel.is_cancelled() {
            self.closed = true;
            return Pull::End;
        }
        let mut frames = Vec::new();
        if let Some(init) = self.initial.take() {
            frames.push(init);
        }
        frames.append(&mut self.pending);
        loop {
            match self.rx.try_recv() {
                Ok((bid, snap)) if bid == self.bot_id => {
                    frames.push(format!("event: snapshot\ndata: {snap}\n\n"));
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                    self.closed = true;
                    break;
                }
            }
        }
        if !frames.is_empty() {
            Pull::Frames(frames)
        } else if self.closed {
            Pull::End
        } else {
            Pull::Wait
        }
    }

    fn changed(&mut self) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + '_>> {
        Box::pin(async move {
            if self.closed || self.cancel.is_cancelled() {
                self.closed = true;
                return false;
            }
            if self.initial.is_some() || !self.pending.is_empty() {
                return true;
            }
            loop {
                tokio::select! {
                    () = self.cancel.cancelled() => {
                        self.closed = true;
                        return false;
                    }
                    msg = self.rx.recv() => {
                        match msg {
                            Ok((bid, snap)) if bid == self.bot_id => {
                                self.pending.push(format!("event: snapshot\ndata: {snap}\n\n"));
                                return true;
                            }
                            Ok(_) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                self.closed = true;
                                return false;
                            }
                        }
                    }
                }
            }
        })
    }

    fn close(&mut self, _finished: bool) {
        self.closed = true;
        self.cancel.cancel();
    }

    fn is_closed(&self) -> bool {
        self.closed || self.cancel.is_cancelled()
    }
}

struct CliRemoteBotSessionHost {
    bots: Arc<CliBots>,
}

impl RemoteBotSessionHost for CliRemoteBotSessionHost {
    fn session<'a>(
        &'a self,
        bot_id: &'a str,
        _audience: BotSessionAudience,
    ) -> BoxFut<'a, HostResult<aiden_json::Value>> {
        Box::pin(async move {
            let snap = self.bots.durable_session_snapshot(bot_id).await.map_err(HostError::msg)?;
            Ok(serde_to_aiden_json(&snap))
        })
    }

    fn open_events<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        _audience: BotSessionAudience,
        admit: &'a (dyn Fn() -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Box<dyn SseCursor>>> {
        Box::pin(async move {
            admit()?;
            let rx = self.bots.session_event_tx.subscribe();
            let snap = self.bots.durable_session_snapshot(bot_id).await.map_err(HostError::msg)?;
            let cancel = CancellationToken::new();
            self.bots
                .device_sse_cancels
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(device_id.to_owned())
                .or_default()
                .push(cancel.clone());
            Ok(Box::new(CliBotSessionSseCursor {
                bot_id: bot_id.to_owned(),
                initial: Some(format!("event: snapshot\ndata: {snap}\n\n")),
                pending: Vec::new(),
                rx,
                cancel,
                closed: false,
            }) as Box<dyn SseCursor>)
        })
    }

    fn send<'a>(
        &'a self,
        _device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a aiden_json::Value,
        _handoffs: bool,
    ) -> BoxFut<'a, HostResult<aiden_json::Value>> {
        Box::pin(async move {
            let text = body.get("text").and_then(aiden_json::Value::as_str).unwrap_or("");
            let res = self.bots.send_durable(bot_id, text, Some(key), None).await.map_err(HostError::msg)?;
            Ok(serde_to_aiden_json(&res))
        })
    }

    fn resume<'a>(
        &'a self,
        _device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        _body: &'a aiden_json::Value,
        _handoffs: bool,
        _routine_models: bool,
    ) -> BoxFut<'a, HostResult<aiden_json::Value>> {
        Box::pin(async move {
            let res = self.bots.resume_durable(bot_id, Some(key)).await.map_err(HostError::msg)?;
            Ok(serde_to_aiden_json(&res))
        })
    }

    fn dismiss<'a>(
        &'a self,
        _device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        _body: &'a aiden_json::Value,
        _handoffs: bool,
    ) -> BoxFut<'a, HostResult<aiden_json::Value>> {
        Box::pin(async move {
            let res = self.bots.dismiss_durable(bot_id, Some(key)).await.map_err(HostError::msg)?;
            Ok(serde_to_aiden_json(&res))
        })
    }

    fn stop<'a>(
        &'a self,
        _device_id: &'a str,
        bot_id: &'a str,
        _key: &'a str,
        _body: &'a aiden_json::Value,
        _handoffs: bool,
    ) -> BoxFut<'a, HostResult<aiden_json::Value>> {
        Box::pin(async move {
            let _ = self.bots.stop_bot_active_turns(bot_id).await;
            let snap = self.bots.durable_session_snapshot(bot_id).await.map_err(HostError::msg)?;
            Ok(serde_to_aiden_json(&snap))
        })
    }

    fn answer_question<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _wait_id: &'a str,
        _key: &'a str,
        _body: &'a aiden_json::Value,
        _handoffs: bool,
    ) -> BoxFut<'a, HostResult<aiden_json::Value>> {
        Box::pin(async move {
            Err(HostError::service(aiden_remote_proto::ErrorCode::NotFound, "This endpoint is unavailable.", 404))
        })
    }

    fn owns_approval(&self, approval_id: &str) -> bool {
        self.bots.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner).contains_key(approval_id)
    }

    fn respond_approval<'a>(
        &'a self,
        _device_id: &'a str,
        approval_id: &'a str,
        decision: &'a str,
        _key: &'a str,
        _scope: Option<&'a str>,
        _allowed: bool,
    ) -> BoxFut<'a, HostResult<aiden_json::Value>> {
        Box::pin(async move {
            let allow = decision == "allow";
            let pending =
                self.bots.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner).remove(approval_id);
            let Some(item) = pending else {
                return Err(HostError::service(
                    aiden_remote_proto::ErrorCode::NotFound,
                    "This approval is no longer pending.",
                    404,
                ));
            };
            if let Some(tx) = item.responder.lock().unwrap_or_else(PoisonError::into_inner).take() {
                let _ignored = tx.send(allow);
            }
            Ok(aiden_json::json!({ "approvalId": approval_id, "decision": decision }))
        })
    }
}

// =================================================================================================
// Real CLI Remote + Workspace API + Approved Roots + MCP Apps (`packages/cli/src/{remote,apps}.ts`)
// =================================================================================================

/// Wraps [`ChatStore`] with [`ChatDeletionGate`] so `DELETE /chats/{id}` records a deletion
/// tombstone, cancels any running turn, and waits for idle *before* removing the chat from disk,
/// then cleans up session journals, memory, effects, and Bot/background subagents.
struct PreCancelChats {
    store: Arc<ChatStore>,
    gate: Arc<aiden_chats::deletion::ChatDeletionGate>,
    daemon_chats: Arc<DaemonChats>,
    background_subagents: Arc<CliBackgroundSubagents>,
    effects: Arc<aiden_agent_runtime::effects::EffectStore>,
    agent_dir: PathBuf,
    stderr: OutputSink,
    rt_handle: tokio::runtime::Handle,
}

impl PreCancelChats {
    fn deleting_err() -> HostError {
        HostError::service(aiden_remote_proto::ErrorCode::OperationInProgress, "This chat is being deleted.", 409)
    }
}

impl aiden_remote_server::chats::ChatBackend for PreCancelChats {
    fn list_summary_metadata(&self) -> HostResult<Vec<aiden_json::Object>> {
        aiden_remote_server::chats::ChatBackend::list_summary_metadata(self.store.as_ref())
    }

    fn list_all(&self) -> HostResult<Vec<aiden_json::Object>> {
        aiden_remote_server::chats::ChatBackend::list_all(self.store.as_ref())
    }

    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<aiden_json::Object>> {
        aiden_remote_server::chats::ChatBackend::list_regular(self.store.as_ref(), workspace_id)
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<aiden_json::Object>> {
        aiden_remote_server::chats::ChatBackend::get(self.store.as_ref(), chat_id)
    }

    fn create(
        &self,
        workspace_id: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> HostResult<aiden_json::Object> {
        aiden_remote_server::chats::ChatBackend::create(self.store.as_ref(), workspace_id, provider_id, model)
    }

    fn create_with(
        &self,
        workspace_id: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
        options: &aiden_remote_server::chats::ChatCreateOptions,
    ) -> HostResult<aiden_json::Object> {
        aiden_remote_server::chats::ChatBackend::create_with(
            self.store.as_ref(),
            workspace_id,
            provider_id,
            model,
            options,
        )
    }

    fn append(
        &self,
        chat_id: &str,
        message: &aiden_json::Value,
        provider_id: &str,
        model: &str,
    ) -> HostResult<aiden_json::Object> {
        if self.gate.is_deleting(chat_id) {
            return Err(Self::deleting_err());
        }
        aiden_remote_server::chats::ChatBackend::append(self.store.as_ref(), chat_id, message, provider_id, model)
    }

    fn rename(&self, chat_id: &str, title: &str, revision: &str) -> HostResult<aiden_json::Object> {
        if self.gate.is_deleting(chat_id) {
            return Err(Self::deleting_err());
        }
        aiden_remote_server::chats::ChatBackend::rename(self.store.as_ref(), chat_id, title, revision)
    }

    fn remove(&self, chat_id: &str, revision: &str) -> HostResult<()> {
        self.daemon_chats
            .assert_chat_deletions_readable()
            .map_err(|message| HostError::service(aiden_remote_proto::ErrorCode::OperationInProgress, message, 409))?;
        let deletion = self.gate.begin(chat_id).map_err(|_| Self::deleting_err())?;

        // 0. Verify caller's `If-Match` revision BEFORE cancelling any running turn (while the
        //    deletion gate blocks any concurrent user appends/renames).
        match aiden_remote_server::chats::ChatBackend::get(self.store.as_ref(), chat_id) {
            Ok(Some(chat)) => {
                if !aiden_remote_host::chats::revision_matches(revision, &chat) {
                    deletion.release();
                    return Err(HostError::service(
                        aiden_remote_proto::ErrorCode::RevisionConflict,
                        "The chat changed. Refresh it before trying again.",
                        409,
                    ));
                }
            }
            Ok(None) => {
                deletion.release();
                return Err(HostError::service(aiden_remote_proto::ErrorCode::NotFound, "Chat not found.", 404));
            }
            Err(err) => {
                deletion.release();
                return Err(err);
            }
        }

        // 1. Tombstone + cancel running turn + wait for idle BEFORE removing the chat from disk.
        let mut all_clean = true;
        if let Err(err) = self.daemon_chats.record_chat_deletion_tombstone(chat_id) {
            all_clean = false;
            (self.stderr)(&format!("aiden: failed to record chat deletion tombstone: {err}\n"));
        }
        std::thread::scope(|scope| {
            drop(
                scope
                    .spawn(|| {
                        self.rt_handle.block_on(async {
                            self.daemon_chats.cancel_chat(chat_id, "chat_deletion").await;
                            let _ = self.daemon_chats.wait_for_chat_idle(chat_id).await;
                        });
                    })
                    .join(),
            );
        });

        // 2. Remove the chat record atomically once idle (refreshing revision in case the
        //    cancelled turn itself flushed its terminal state while winding down under our gate).
        let effective_rev = aiden_remote_server::chats::ChatBackend::get(self.store.as_ref(), chat_id)
            .ok()
            .flatten()
            .map(|chat| aiden_remote_host::chats::chat_revision(&chat))
            .unwrap_or_else(|| revision.to_owned());
        let removed = aiden_remote_server::chats::ChatBackend::remove(self.store.as_ref(), chat_id, &effective_rev);

        // 3. Clean up journals, memory, effects, and Bot/background subagents (or clear tombstone on failed remove).
        if removed.is_ok() {
            std::thread::scope(|scope| {
                let clean = scope
                    .spawn(|| {
                        let mut clean = all_clean;
                        self.rt_handle.block_on(async {
                            if let Err(err) = self.daemon_chats.remove_session_journal(chat_id) {
                                clean = false;
                                (self.stderr)(&format!("aiden: failed to delete chat journal: {err}\n"));
                            }
                            self.daemon_chats.forget_memory_facts_told(chat_id);
                            if let Err(err) = self.effects.delete_chat(chat_id) {
                                clean = false;
                                (self.stderr)(&format!("aiden: failed to delete chat effects: {err}\n"));
                            }
                            if let Err(err) = delete_cli_bot_subagent_history(&self.agent_dir, chat_id) {
                                clean = false;
                                (self.stderr)(&format!("aiden: failed to delete Bot subagent history: {err}\n"));
                            }
                            if let Err(err) = self.background_subagents.delete_chat(chat_id).await {
                                clean = false;
                                (self.stderr)(&format!("aiden: failed to purge background subagents: {err}\n"));
                            }
                        });
                        clean
                    })
                    .join()
                    .unwrap_or(false);
                if clean && let Err(err) = self.daemon_chats.clear_chat_deletion_tombstone(chat_id) {
                    (self.stderr)(&format!("aiden: failed to clear chat deletion tombstone: {err}\n"));
                }
            });
        } else {
            let _ignored = self.daemon_chats.clear_chat_deletion_tombstone(chat_id);
        }

        deletion.release();
        removed
    }

    fn read_image(&self, sha256: &str, size: u64) -> HostResult<Option<Vec<u8>>> {
        aiden_remote_server::chats::ChatBackend::read_image(self.store.as_ref(), sha256, size)
    }

    fn append_with_thinking_level(
        &self,
        chat_id: &str,
        message: &aiden_json::Value,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
    ) -> HostResult<aiden_json::Object> {
        if self.gate.is_deleting(chat_id) {
            return Err(Self::deleting_err());
        }
        aiden_remote_server::chats::ChatBackend::append_with_thinking_level(
            self.store.as_ref(),
            chat_id,
            message,
            provider_id,
            model,
            thinking_level,
        )
    }
}

#[derive(Clone)]
struct LiveAttentionEntry {
    run_id: String,
    run_started_at: f64,
    attention_since: Option<f64>,
    summary: Option<String>,
}

struct JournalAttentionSource(Arc<RemoteRunRegistry>);

impl AttentionRunSource for JournalAttentionSource {
    fn on_change(&self, listener: AttentionListener) -> ChatSubscription {
        let detach = self.0.on_change(Arc::new(move |summary, removed| {
            let run = AttentionRun {
                run_id: summary.run_id.clone(),
                chat_id: summary.chat_id.clone(),
                state: summary.state.as_str().to_owned(),
                pending_approval_ids: summary.pending_approval_ids.clone(),
                pending_question_ids: summary.pending_question_ids.clone(),
            };
            listener(&run, removed);
        }));
        ChatSubscription::new(detach)
    }
}

struct CliDaemonTurnRunner {
    chats: Arc<DaemonChats>,
    workspaces: Arc<CliWorkspaceRuntime>,
    remote_run_journal: Arc<RemoteRunRegistry>,
    attention_runs: Arc<Mutex<HashMap<String, LiveAttentionEntry>>>,
    clock: Arc<dyn aiden_core::Clock>,
}

impl TurnRunner for CliDaemonTurnRunner {
    fn is_busy(&self, chat_id: &str) -> bool {
        self.chats.is_chat_busy(chat_id)
    }

    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async move {
            let chat_obj = self.chats.chat_store.get(&start.chat_id).map_err(|e| TurnRefusal::Failed(e.to_string()))?;
            let workspace_id = chat_obj
                .as_ref()
                .and_then(|c| c.get("workspaceId").and_then(aiden_json::Value::as_str))
                .unwrap_or("")
                .to_owned();
            if !workspace_id.is_empty() {
                match self.workspaces.get_record(&workspace_id) {
                    Err(err) => {
                        let message = format!("Could not read workspace configuration: {err}");
                        let payload = aiden_json::json!({
                            "chatId": start.chat_id.as_str(),
                            "streamId": start.stream_id.as_str(),
                            "message": message.as_str(),
                        });
                        drop(start.owner.send("chat:error", &payload));
                        return Err(TurnRefusal::Failed(message));
                    }
                    Ok(Some(record)) => {
                        let ws_val = aiden_json::Value::Object(record.to_remote_object());
                        if let Some(refusal) =
                            workspace_folder_remote_refusal(&ws_val, WorkspaceFolderRefusalHost::Server)
                        {
                            let payload = aiden_json::json!({
                                "chatId": start.chat_id.as_str(),
                                "streamId": start.stream_id.as_str(),
                                "message": refusal.message.as_str(),
                            });
                            drop(start.owner.send("chat:error", &payload));
                            return Err(TurnRefusal::Failed(refusal.message));
                        }
                    }
                    Ok(None) => {}
                }
            }
            let Some(lease) = self.chats.begin_chat_turn(&start.chat_id, &start.stream_id, &start.owner.document_id)
            else {
                return Err(TurnRefusal::Busy);
            };
            let stream_id_c = start.stream_id.clone();
            let chat_id_c = start.chat_id.clone();
            let journal_c = Arc::clone(&self.remote_run_journal);
            let attn_c = Arc::clone(&self.attention_runs);
            let clock_c = Arc::clone(&self.clock);
            let stream_owner = start.owner.clone();
            let daemon_owner = DaemonTurnOwnerClient::new(&start.owner.document_id).with_event_sink(Arc::new(
                move |channel: &str, payload: &aiden_json::Value| {
                    drop(stream_owner.send(channel, payload));
                    journal_c.publish(&stream_id_c, channel, payload);
                    match channel {
                        "chat:approval" => {
                            let summary =
                                payload.get("summary").and_then(aiden_json::Value::as_str).map(ToOwned::to_owned);
                            let mut guard = attn_c.lock().unwrap_or_else(PoisonError::into_inner);
                            if let Some(entry) = guard.get_mut(&chat_id_c)
                                && entry.run_id == stream_id_c
                            {
                                entry.attention_since = Some(clock_c.now_ms() as f64);
                                entry.summary = summary;
                            }
                        }
                        "chat:done" | "chat:error" => {
                            {
                                let mut guard = attn_c.lock().unwrap_or_else(PoisonError::into_inner);
                                if guard.get(&chat_id_c).is_some_and(|e| e.run_id == stream_id_c) {
                                    guard.remove(&chat_id_c);
                                }
                            }
                            journal_c.settle(&stream_id_c);
                        }
                        _ => {}
                    }
                },
            ));
            let prompt_text = start.skill.as_ref().map_or_else(|| start.text.clone(), |s| s.formatted_prompt.clone());
            let params = DaemonTurnStartParams {
                chat_id: start.chat_id.clone(),
                workspace_id,
                provider_id: start.provider_id.clone(),
                model: start.model_id.clone(),
                text: prompt_text,
                usage_source: "chat".to_owned(),
                bot_audience_id: None,
            };
            self.remote_run_journal.begin(&start.stream_id, &start.chat_id, HostRunOrigin::Remote);
            self.attention_runs.lock().unwrap_or_else(PoisonError::into_inner).insert(
                start.chat_id.clone(),
                LiveAttentionEntry {
                    run_id: start.stream_id.clone(),
                    run_started_at: self.clock.now_ms() as f64,
                    attention_since: None,
                    summary: None,
                },
            );
            lease.settle_async_work();
            match self.chats.start(&start.stream_id, params, daemon_owner).await {
                Ok(true) => Ok(()),
                Ok(false) => {
                    self.attention_runs.lock().unwrap_or_else(PoisonError::into_inner).remove(&start.chat_id);
                    self.remote_run_journal.settle(&start.stream_id);
                    lease.release();
                    Err(TurnRefusal::Busy)
                }
                Err(err) => {
                    self.attention_runs.lock().unwrap_or_else(PoisonError::into_inner).remove(&start.chat_id);
                    self.remote_run_journal.settle(&start.stream_id);
                    lease.release();
                    Err(TurnRefusal::Failed(err))
                }
            }
        })
    }

    fn start_bot(&self, start: TurnStart, bot_audience_id: String) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async move {
            let Some(lease) = self.chats.begin_chat_turn(&start.chat_id, &start.stream_id, &start.owner.document_id)
            else {
                return Err(TurnRefusal::Busy);
            };
            let stream_owner = start.owner.clone();
            let daemon_owner = DaemonTurnOwnerClient::new(&start.owner.document_id).with_event_sink(Arc::new(
                move |channel: &str, payload: &aiden_json::Value| {
                    drop(stream_owner.send(channel, payload));
                },
            ));
            let prompt_text = start.skill.as_ref().map_or_else(|| start.text.clone(), |s| s.formatted_prompt.clone());
            let params = DaemonTurnStartParams {
                chat_id: start.chat_id.clone(),
                workspace_id: String::new(),
                provider_id: start.provider_id.clone(),
                model: start.model_id.clone(),
                text: prompt_text,
                usage_source: "chat".to_owned(),
                bot_audience_id: Some(bot_audience_id),
            };
            lease.settle_async_work();
            match self.chats.start(&start.stream_id, params, daemon_owner).await {
                Ok(true) => Ok(()),
                Ok(false) => {
                    lease.release();
                    Err(TurnRefusal::Busy)
                }
                Err(err) => {
                    lease.release();
                    Err(TurnRefusal::Failed(err))
                }
            }
        })
    }

    fn cancel(&self, stream_id: &str, owner_document_id: &str) -> bool {
        self.chats.cancel(stream_id, owner_document_id)
    }

    fn approve(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
        owner_document_id: &str,
        _scope: Option<ApprovalScope>,
    ) -> bool {
        let mapped = match decision {
            ApprovalDecision::Allow => DaemonApprovalDecision::Allow,
            ApprovalDecision::Deny => DaemonApprovalDecision::Deny,
        };
        let ok = self.chats.approve(approval_id, mapped, owner_document_id);
        if ok {
            let res = match decision {
                ApprovalDecision::Allow => HostRunPromptResolution::Approval { decision: "allow" },
                ApprovalDecision::Deny => HostRunPromptResolution::Approval { decision: "deny" },
            };
            if let Some(run_id) = self.remote_run_journal.run_for_prompt(approval_id)
                && let Some(summary) = self.remote_run_journal.summary(&run_id)
                && let Some(entry) =
                    self.attention_runs.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&summary.chat_id)
            {
                entry.attention_since = None;
                entry.summary = None;
            }
            self.remote_run_journal.resolve_attention(approval_id, Some(res));
        }
        ok
    }
}

struct StateApprovedRootsPort {
    agent_dir: PathBuf,
    approval_store: PathBuf,
}

impl aiden_remote_host::browser::ApprovedRootsPort for StateApprovedRootsPort {
    fn approved_roots(&self) -> HostResult<Vec<aiden_remote_host::handles::ApprovedRootView>> {
        // Read live approved roots directly from `<agentDir>/remote.json` without `block_in_place`.
        let roots = read_live_approved_roots_from_disk(&self.agent_dir);
        Ok(roots
            .into_iter()
            .filter_map(|v| {
                let parsed = aiden_json::parse(&v.to_string()).ok()?;
                let obj = parsed.as_object()?;
                let r = aiden_remote_host::state::ApprovedRoot::from_object(obj)?;
                Some(aiden_remote_host::handles::ApprovedRootView {
                    id: r.id,
                    label: r.label,
                    folder_path: r.folder_path,
                    device: r.device,
                    inode: r.inode,
                    policy_revision: r.policy_revision,
                    created_at: r.created_at,
                    bots_only: r.bots_only,
                })
            })
            .collect())
    }

    fn approval_store(&self) -> PathBuf {
        self.approval_store.clone()
    }
}

struct CliUsageSource {
    agent_dir: PathBuf,
}

impl UsageSource for CliUsageSource {
    fn summary(&self, range: &str) -> HostResult<aiden_json::Value> {
        let summary = usage_summary_for_range(&self.agent_dir, range).map_err(HostError::msg)?;
        Ok(summary.to_value())
    }
}

struct CliWorkspaceLifecycle {
    on_change: Arc<dyn Fn() + Send + Sync>,
}

impl WorkspaceLifecycle for CliWorkspaceLifecycle {
    fn registered(&self, _workspace_id: &str, _folder_path: &str) {
        (self.on_change)();
    }

    fn removed(&self, _workspace_id: &str) {
        (self.on_change)();
    }
}

struct CliMemorySettingsStore {
    path: PathBuf,
}

impl aiden_remote_host::memory_settings::MemorySettingsStore for CliMemorySettingsStore {
    fn get_settings(&self) -> BoxFut<'_, HostResult<aiden_json::Value>> {
        Box::pin(async move {
            let val = read_json::<Value>(&self.path).map_err(HostError::msg)?.unwrap_or_else(|| json!({}));
            aiden_json::parse(&val.to_string()).map_err(|e| HostError::msg(e.to_string()))
        })
    }

    fn set_memory_enabled(&self, enabled: bool) -> BoxFut<'_, HostResult<aiden_json::Value>> {
        Box::pin(async move {
            let mut val = read_json::<Value>(&self.path).map_err(HostError::msg)?.unwrap_or_else(|| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("memoryEnabled".to_owned(), Value::Bool(enabled));
            }
            atomic_json(&self.path, &val).map_err(HostError::msg)?;
            aiden_json::parse(&val.to_string()).map_err(|e| HostError::msg(e.to_string()))
        })
    }
}

fn build_cli_remote_schedule_port(
    scheduler: Arc<CliScheduler>,
    workspaces: Arc<CliWorkspaceRuntime>,
    agent_dir: PathBuf,
    env: EnvSnapshot,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> Arc<dyn SchedulesPort> {
    struct StartupScheduleAppDeps {
        scheduler: Arc<CliScheduler>,
        workspaces: Arc<CliWorkspaceRuntime>,
        agent_dir: PathBuf,
        env: EnvSnapshot,
    }

    impl StartupScheduleAppDeps {
        fn read_settings_sync(&self) -> ScheduledTaskSettings {
            let raw =
                read_json::<Value>(&self.agent_dir.join("aiden.json")).ok().flatten().unwrap_or_else(|| json!({}));
            let mut settings = ScheduledTaskSettings::default();
            if let Some(enabled) = raw.get("scheduledTasksEnabled").and_then(Value::as_bool) {
                settings.enabled = enabled;
            }
            if let Some(mode) =
                raw.get("scheduledDefaultMode").and_then(Value::as_str).and_then(ScheduledTaskMode::parse)
            {
                settings.default_mode = mode;
            }
            if let Some(perm) =
                raw.get("scheduledDefaultPermission").and_then(Value::as_str).and_then(ScheduledTaskPermission::parse)
            {
                settings.default_permission = perm;
            }
            if let Some(mcp) = raw.get("scheduledDefaultMcpEnabled").and_then(Value::as_bool) {
                settings.default_mcp_enabled = mcp;
            }
            if let Some(notify) = raw.get("scheduledDefaultNotify").and_then(Value::as_bool) {
                settings.default_notify = notify;
            }
            if let Some(tz) = raw.get("scheduledTasksTimezone").and_then(Value::as_str) {
                settings.default_timezone = tz.to_owned();
            }
            if let Some(ka) = raw.get("scheduledTasksKeepAwake").and_then(Value::as_bool) {
                settings.keep_awake_while_working = ka;
            }
            if let Some(cb) = raw.get("chatCheckBacksEnabled").and_then(Value::as_bool) {
                settings.chat_check_backs = cb;
            }
            settings
        }
    }

    impl ScheduledTaskAppDeps for StartupScheduleAppDeps {
        fn list_tasks<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Vec<ScheduledTask>, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(self.scheduler.store.list().await) })
        }

        fn get_task<'life0, 'life1, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Option<ScheduledTask>, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(self.scheduler.store.get(id).await) })
        }

        fn list_runs<'life0, 'life1, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<ScheduledRun>, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(self.scheduler.store.runs(id, 50).await) })
        }

        fn clear_origin_chat<'life0, 'life1, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
            expected_updated_at: Option<i64>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Option<ScheduledTask>, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.scheduler.store.clear_origin_chat(id, None, expected_updated_at).await })
        }

        fn save_task<'life0, 'async_trait>(
            &'life0 self,
            input: ScheduledTaskInput,
            _expected_updated_at: Option<i64>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledTask, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.scheduler.save_input(input, false).await })
        }

        fn remove_task<'life0, 'life1, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
            expected_updated_at: Option<i64>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.scheduler
                    .service
                    .remove(id, ServiceMutationOptions { expected_updated_at, ..Default::default() })
                    .await
            })
        }

        fn pause_task<'life0, 'life1, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
            expected_updated_at: Option<i64>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledTask, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.scheduler
                    .service
                    .pause(id, ServiceMutationOptions { expected_updated_at, ..Default::default() })
                    .await
            })
        }

        fn resume_task<'life0, 'life1, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
            expected_updated_at: Option<i64>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledTask, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.scheduler
                    .service
                    .resume(id, ServiceMutationOptions { expected_updated_at, ..Default::default() })
                    .await
            })
        }

        fn run_now<'life0, 'life1, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
            options: LifecycleSaveOptions,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledRun, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.scheduler
                    .service
                    .run_now(id, ServiceMutationOptions { run_id: options.run_id, ..Default::default() })
                    .await
            })
        }

        fn set_global_enabled<'life0, 'async_trait>(
            &'life0 self,
            enabled: bool,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.scheduler.service.set_global_enabled(enabled).await })
        }

        fn get_settings<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ScheduledTaskSettings, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(self.read_settings_sync()) })
        }

        fn apply_settings_patch<'life0, 'async_trait>(
            &'life0 self,
            patch: ScheduledSettingsPatch,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ScheduledTaskSettings, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let mut next = self.read_settings_sync();
                if let Some(v) = patch.scheduled_tasks_enabled {
                    next.enabled = v;
                }
                if let Some(v) = patch.scheduled_default_mode {
                    next.default_mode = v;
                }
                if let Some(v) = patch.scheduled_default_permission {
                    next.default_permission = v;
                }
                if let Some(v) = patch.scheduled_default_mcp_enabled {
                    next.default_mcp_enabled = v;
                }
                if let Some(v) = patch.scheduled_default_notify {
                    next.default_notify = v;
                }
                if let Some(v) = patch.scheduled_default_timezone {
                    next.default_timezone = v;
                }
                if let Some(v) = patch.keep_awake_while_working {
                    next.keep_awake_while_working = v.unwrap_or(true);
                }
                if let Some(v) = patch.chat_check_backs {
                    next.chat_check_backs = v.unwrap_or(true);
                }
                let path = self.agent_dir.join("aiden.json");
                let mut raw = read_json::<Value>(&path)?.unwrap_or_else(|| json!({}));
                let Some(obj) = raw.as_object_mut() else {
                    return Err("aiden.json must be a JSON object.".to_owned());
                };
                obj.insert("scheduledTasksEnabled".to_owned(), json!(next.enabled));
                obj.insert("scheduledDefaultMode".to_owned(), json!(next.default_mode.as_str()));
                obj.insert("scheduledDefaultPermission".to_owned(), json!(next.default_permission.as_str()));
                obj.insert("scheduledDefaultMcpEnabled".to_owned(), json!(next.default_mcp_enabled));
                obj.insert("scheduledDefaultNotify".to_owned(), json!(next.default_notify));
                obj.insert("scheduledTasksTimezone".to_owned(), json!(next.default_timezone));
                obj.insert("scheduledTasksKeepAwake".to_owned(), json!(next.keep_awake_while_working));
                obj.insert("chatCheckBacksEnabled".to_owned(), json!(next.chat_check_backs));
                atomic_json(&path, &raw)?;
                Ok(next)
            })
        }

        fn get_workspace<'life0, 'life1, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<AppWorkspaceInfo>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.workspaces.get_record(id).ok().flatten().map(|r| AppWorkspaceInfo {
                    id: r.id,
                    name: r.name,
                    folder_path: PathBuf::from(r.folder_path),
                    permission: r.access,
                })
            })
        }

        fn list_mcp_servers<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<AppMcpServer>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                load_cli_mcp_servers_for_pool(&self.agent_dir.join("aiden-mcp.json"))
                    .into_iter()
                    .map(|s| AppMcpServer { id: s.id, name: s.name, enabled: s.enabled, hidden: false })
                    .collect()
            })
        }

        fn list_scripts<'life0, 'life1, 'async_trait>(
            &'life0 self,
            workspace_id: Option<&'life1 str>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<String>, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let root = workspace_id
                    .and_then(|id| self.workspaces.get_record(id).ok().flatten())
                    .filter(|w| w.access != "none")
                    .map(|w| PathBuf::from(w.folder_path));
                let home = aiden_profile::home_dir(&self.env);
                list_scheduled_scripts(root.as_deref(), home.as_deref())
            })
        }
    }

    struct StartupRemoteScheduleAppPort {
        app: Arc<ScheduledTaskApplicationService>,
        scheduler: Arc<CliScheduler>,
        agent_dir: PathBuf,
        env: EnvSnapshot,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    }

    impl RemoteScheduleAppPort for StartupRemoteScheduleAppPort {
        fn list<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Vec<ScheduledTask>, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.app.list().await })
        }

        fn get<'life0, 'life1, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledTask, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.app.get(id).await })
        }

        fn save<'life0, 'life1, 'async_trait>(
            &'life0 self,
            input: ScheduledTaskInput,
            expected_revision: Option<&'life1 str>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledTask, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.app.save(input, None, expected_revision).await })
        }

        fn remove<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
            expected_revision: Option<&'life2 str>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.app.remove(id, expected_revision).await })
        }

        fn pause<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
            expected_revision: Option<&'life2 str>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledTask, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.app.pause(id, expected_revision).await })
        }

        fn resume<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
            expected_revision: Option<&'life2 str>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledTask, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.app.resume(id, expected_revision).await })
        }

        fn run_now<'life0, 'life1, 'life2, 'life3, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
            run_id: &'life2 str,
            expected_revision: Option<&'life3 str>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            'life3: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.app.run_now(id, Some(run_id.to_owned()), expected_revision).await?;
                Ok(())
            })
        }

        fn runs<'life0, 'life1, 'async_trait>(
            &'life0 self,
            id: &'life1 str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<ScheduledRun>, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.app.runs(id).await })
        }

        fn preview(&self, cron: &str, timezone: &str, count: usize) -> Result<Vec<i64>, String> {
            next_scheduled_runs(cron, timezone, count, (self.now)())
        }

        fn scripts<'life0, 'life1, 'async_trait>(
            &'life0 self,
            workspace_id: Option<&'life1 str>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<String>, String>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.app.scripts(workspace_id).await })
        }

        fn prepare_script<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            script: &'life1 str,
            workspace_id: Option<&'life2 str>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<PreparedScriptSelection, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.app.prepare_script(script, workspace_id).await })
        }

        fn existing_script_selection(&self, task: &ScheduledTask) -> PreparedScriptSelection {
            self.app.existing_script_selection(task)
        }

        fn mcp_servers<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Vec<RemoteMcpServerItem>, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(self.app.mcp_servers().await) })
        }

        fn settings<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<RevisionedSettings, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.app.settings().await })
        }

        fn update_settings<'life0, 'life1, 'async_trait>(
            &'life0 self,
            expected_revision: &'life1 str,
            patch: Map<String, Value>,
            _keep_awake_revision: bool,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<RevisionedSettings, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let parsed = scheduled_settings_patch(&patch, validate_timezone)?;
                self.app.update_settings(expected_revision, parsed).await
            })
        }

        fn is_running(&self, id: &str) -> bool {
            self.scheduler.service.try_is_running(id)
        }

        fn resolve_model<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            provider_id: Option<&'life1 str>,
            model_id: Option<&'life2 str>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ResolvedRemoteModel, String>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let pid = provider_id.unwrap_or("").trim().to_owned();
                let mid = model_id.unwrap_or("").trim().to_owned();
                if pid.is_empty() || mid.is_empty() {
                    return Err("Select an explicit provider and model for unattended inference.".to_owned());
                }
                let rt = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone())?;
                if rt.get_model(&pid, &mid).is_none() {
                    return Err(format!("Model {pid}/{mid} is unavailable."));
                }
                Ok(ResolvedRemoteModel { provider_id: pid, model_id: mid })
            })
        }
    }

    let app = Arc::new(ScheduledTaskApplicationService::new(Arc::new(StartupScheduleAppDeps {
        scheduler: Arc::clone(&scheduler),
        workspaces,
        agent_dir: agent_dir.clone(),
        env: env.clone(),
    })));
    let remote_port = Arc::new(StartupRemoteScheduleAppPort { app, scheduler, agent_dir, env, now: Arc::clone(&now) });
    let remote_svc = AidenRemoteScheduleService::new(remote_port, Some(now), None);
    Arc::new(ScheduleServicePort::new(remote_svc))
}

struct ChatServiceRevokeAdapter(Arc<ChatService>);

impl DeviceResource for ChatServiceRevokeAdapter {
    fn revoke_device(&self, device_id: &str) {
        self.0.revoke_device(device_id);
    }
}

struct WorkspaceOwnersRevokeAdapter(Arc<WorkspaceOwnerRegistry>);

impl DeviceResource for WorkspaceOwnersRevokeAdapter {
    fn revoke_device(&self, device_id: &str) {
        self.0.revoke_device(device_id);
    }
}

fn parse_apps_connect_args(args: &[String]) -> Result<(String, AidenMcpAccessLevel), String> {
    let mut words = Vec::new();
    let mut access = AidenMcpAccessLevel::Read;
    let mut idx = 0usize;
    while idx < args.len() {
        let arg = args[idx].as_str();
        if arg == "--access" || arg.starts_with("--access=") {
            let raw = if arg == "--access" {
                idx += 1;
                args.get(idx).map(String::as_str).unwrap_or("")
            } else {
                arg.strip_prefix("--access=").unwrap_or("")
            };
            access = match raw {
                "read" => AidenMcpAccessLevel::Read,
                "supervised" => AidenMcpAccessLevel::Supervised,
                _ => return Err("Access is read or supervised.".to_owned()),
            };
        } else if arg.starts_with("--") {
            return Err(CLI_APPS_USAGE.to_owned());
        } else {
            words.push(arg);
        }
        idx += 1;
    }
    let name = words.join(" ").trim().to_owned();
    if name.is_empty() {
        return Err("Name the app, for example `aiden apps connect \"Claude Code\"`.".to_owned());
    }
    if name.chars().count() > 80 {
        return Err("An app name is at most 80 characters.".to_owned());
    }
    Ok((name, access))
}

/// CLI Remote wrapper backed by [`RemoteAccessService`], real [`WorkspaceService`],
/// [`ChatService`], [`ApprovedRootService`], [`AidenRemoteBotService`], and [`AidenMcpHost`].
pub struct CliRemote {
    agent_dir: PathBuf,
    service: Arc<RemoteAccessService>,
    /// Paired-device and Remote configuration state registry.
    pub state: Arc<StateRegistry>,
    tailscale: Arc<dyn TailscalePort>,
    roots: Arc<ApprovedRootService>,
    owners: Arc<WorkspaceOwnerRegistry>,
    remote_chats: Arc<ChatService>,
    /// Live Remote SSE stream service.
    pub streams: StreamService,
    /// Live Remote host-run registry backing `/runs/*`, `/host/events`, and Inbox attention state.
    pub runs: Arc<RemoteRunRegistry>,
    /// Turn runner enforcing workspace folder presence and `workspaces.json` integrity.
    pub turn_runner: Arc<dyn TurnRunner>,
    host_feed: Arc<HostFeedService>,
    host_runs: Arc<HostRunService>,
    progress: Arc<ChatProgressService>,
    daemon_chats: Arc<DaemonChats>,
    bots: Arc<CliBots>,
    mcp: Arc<AidenMcpHost>,
    stderr: OutputSink,
    _triage_wake: Mutex<Option<ChatSubscription>>,
    _chat_index_sub: Mutex<Option<ChatSubscription>>,
    _run_change_detach: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Drop for CliRemote {
    fn drop(&mut self) {
        if let Some(sub) = self._triage_wake.lock().unwrap_or_else(PoisonError::into_inner).take() {
            drop(sub);
        }
        if let Some(sub) = self._chat_index_sub.lock().unwrap_or_else(PoisonError::into_inner).take() {
            drop(sub);
        }
        if let Some(detach) = self._run_change_detach.lock().unwrap_or_else(PoisonError::into_inner).take() {
            detach();
        }
    }
}

struct RemoteServiceTailscaleAdapter {
    service: Arc<RemoteAccessService>,
}

impl TailscalePairingServicePort for RemoteServiceTailscaleAdapter {
    fn status(&self) -> BoxFut<'_, Result<TailscaleServiceStatus, String>> {
        Box::pin(async move {
            let st = self.service.status().await.map_err(|e| e.to_string())?;
            Ok(TailscaleServiceStatus {
                connection_mode: st.connection_mode.as_str().to_owned(),
                tailscale_connected: st.tailscale_connected,
                tailscale_error_code: st.tailscale_error_code,
            })
        })
    }

    fn set_connection_mode(&self, mode: &str) -> BoxFut<'_, Result<(), String>> {
        let mode = mode.to_owned();
        Box::pin(async move {
            let parsed =
                ConnectionMode::parse(&mode).ok_or_else(|| "Usage: remote mode lan|tailscale|both".to_owned())?;
            self.service.set_connection_mode(parsed).await.map_err(|e| e.to_string())
        })
    }

    fn connect_tailscale(&self) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async move { self.service.connect_tailscale().await.map_err(|e| e.to_string()) })
    }

    fn begin_pairing(&self, transport: &str) -> BoxFut<'_, Result<Value, String>> {
        let transport = transport.to_owned();
        Box::pin(async move {
            let kind = match transport.as_str() {
                "lan" => PairingTransport::Lan,
                "tailscale" => PairingTransport::Tailscale,
                _ => return Err("Usage: remote pair lan|tailscale".to_owned()),
            };
            let opened = self.service.begin_pairing(kind).await.map_err(|e| e.to_string())?;
            Ok(json!({
                "sessionId": opened.pairing.session_id,
                "manualCode": opened.pairing.manual_code,
                "bootstrap": aiden_json_to_serde(&opened.pairing.bootstrap),
                "qrPayload": opened.qr_payload,
            }))
        })
    }
}

struct TailscalePortNodeAdapter {
    port: Arc<dyn TailscalePort>,
}

impl TailscaleNodePort for TailscalePortNodeAdapter {
    fn status(&self) -> BoxFut<'_, Result<TailscaleNodeInfo, String>> {
        Box::pin(async move {
            let st = self.port.status().await?;
            Ok(TailscaleNodeInfo {
                installed: st.installed,
                dns_name: st.dns_name,
                https_available: st.https_available,
                error_code: st.error_code,
            })
        })
    }
}

fn cli_pairing_status(status: Option<PairingStatus>) -> Value {
    let Some(status) = status else {
        return json!({ "state": "none" });
    };
    match status.state {
        PairingState::Finishing => match status.device_id {
            Some(device_id) => json!({ "sessionId": status.session_id, "state": "paired", "deviceId": device_id }),
            None => json!({ "sessionId": status.session_id, "state": "finishing" }),
        },
        PairingState::AwaitingScan => json!({ "sessionId": status.session_id, "state": "awaiting_scan" }),
        PairingState::Failed => json!({ "sessionId": status.session_id, "state": "failed" }),
        PairingState::Expired => json!({ "sessionId": status.session_id, "state": "expired" }),
    }
}

struct RevokeDeviceDeps<'a> {
    state: &'a Arc<StateRegistry>,
    streams: &'a StreamService,
    remote_chats: &'a Arc<ChatService>,
    owners: &'a Arc<WorkspaceOwnerRegistry>,
    host_feed: &'a Arc<HostFeedService>,
    host_runs: &'a Arc<HostRunService>,
    progress: &'a Arc<ChatProgressService>,
    daemon_chats: &'a Arc<DaemonChats>,
    bots: &'a Arc<CliBots>,
    stderr: &'a OutputSink,
}

async fn revoke_device_runtime(
    deps: RevokeDeviceDeps<'_>,
    device_id: &str,
    notice_policy: BotNoticeRevokePolicy,
) -> Result<bool, String> {
    deps.host_feed.revoke_device(device_id);
    deps.host_runs.revoke_device(device_id);
    deps.progress.revoke_device(device_id);
    deps.daemon_chats.release_device_attendance(device_id);
    let chat_adapter = ChatServiceRevokeAdapter(Arc::clone(deps.remote_chats));
    let owner_adapter = WorkspaceOwnersRevokeAdapter(Arc::clone(deps.owners));
    let revoked = revoke_runtime_device(
        &RevocationResources {
            state: deps.state,
            streams: Some(deps.streams),
            chats: Some(&chat_adapter),
            workspace_owners: &owner_adapter,
        },
        device_id,
    )
    .await
    .map_err(|e| e.to_string())?;
    deps.host_feed.revoke_device(device_id);
    deps.host_runs.revoke_device(device_id);
    deps.progress.revoke_device(device_id);
    deps.daemon_chats.release_device_attendance(device_id);
    deps.bots.revoke_device_streams(device_id);
    match notice_policy {
        BotNoticeRevokePolicy::Required => deps.bots.ensure_init().await?,
        BotNoticeRevokePolicy::WhenAvailable => {
            drop(deps.bots.ensure_init().await);
        }
    }
    let cap = Arc::clone(&deps.bots.capability_store);
    let dev_id = device_id.to_owned();
    let warn_sink = Arc::clone(deps.stderr);
    let notice_res = tokio::task::spawn_blocking(move || {
        revoke_bot_notice_audience(
            || cap.revoke_notice_audience(&dev_id).map(|_| ()),
            notice_policy,
            || {
                warn_sink(
                    "aiden: The app is disconnected, but Bot storage needs repair before its Bot notices can be cleared.\n",
                );
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    if let Err(err) = notice_res {
        return Err(err.to_string());
    }
    Ok(revoked)
}

struct CliRemoteDeps {
    workspaces: Arc<CliWorkspaceRuntime>,
    daemon_chats: Arc<DaemonChats>,
    scheduler: Arc<CliScheduler>,
    bots: Arc<CliBots>,
    background_subagents: Arc<CliBackgroundSubagents>,
    progress_events: Arc<ChatProgressEvents>,
    tailscale_override: Option<Arc<dyn TailscalePort>>,
    bonjour_override: Option<Arc<dyn BonjourPublisher>>,
    port_candidates: Option<Vec<u32>>,
    bind_mode: Option<BindMode>,
    mcp_port: Option<u16>,
    state_deps: Option<Arc<dyn StateDependencies>>,
    stderr: OutputSink,
}

impl CliRemote {
    async fn create(agent_dir: &Path, deps_in: CliRemoteDeps, env: &EnvSnapshot) -> Result<Self, String> {
        let CliRemoteDeps {
            workspaces,
            daemon_chats,
            scheduler,
            bots,
            background_subagents,
            progress_events,
            tailscale_override,
            bonjour_override,
            port_candidates,
            bind_mode,
            mcp_port,
            state_deps,
            stderr,
        } = deps_in;
        let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
        let random: Arc<dyn aiden_remote_crypto::RandomSource> = Arc::new(aiden_remote_crypto::OsRandom);
        let default_port = port_candidates
            .as_ref()
            .and_then(|c| c.iter().copied().find(|&p| (1..65_535).contains(&p) && p.is_multiple_of(2)))
            .unwrap_or(DEFAULT_CLI_REMOTE_PORT);
        let default_doc = create_default_state(
            &mut |size| random.bytes(size).unwrap_or_else(|_| vec![0; size]),
            Some("Aiden CLI"),
            Some(default_port),
        )
        .map_err(|e| e.to_string())?;
        let storage = Arc::new(CliRemoteStateStorage { path: agent_dir.join("remote.json"), default_doc });
        let deps: Arc<dyn StateDependencies> = state_deps.unwrap_or_else(|| {
            Arc::new(SystemStateDependencies { clock: Arc::clone(&clock), random: Arc::clone(&random) })
        });
        let state = Arc::new(StateRegistry::new(storage, deps, Arc::new(HostBots { supported: cfg!(unix) })));
        state.initialize().await.map_err(|e| e.to_string())?;

        let tailscale =
            tailscale_override.unwrap_or_else(|| build_default_tailscale(Arc::clone(&state), Arc::clone(&clock)));
        let bonjour: Arc<dyn BonjourPublisher> = bonjour_override.unwrap_or_else(|| {
            Arc::new(CliBonjourPublisher::new(
                BONJOUR_RETRY_INTERVAL,
                current_platform_name(),
                env.clone(),
                Arc::clone(&stderr),
            ))
        });

        let unix_name = RealHost.hostname();
        let lan_platform = if cfg!(target_os = "macos") { LanPlatform::Darwin } else { LanPlatform::Other };
        let names = lan_hostnames(lan_platform, &unix_name, &|| Box::pin(read_macos_local_hostname())).await;
        let mut cert_hosts = names.certificate;
        for extra in ["127.0.0.1", "localhost"] {
            if !cert_hosts.iter().any(|h| h == extra) {
                cert_hosts.push(extra.to_owned());
            }
        }
        let tls_dir = agent_dir.join("remote-tls");
        let tls_clock = Arc::clone(&clock);
        let load_identity = Arc::new(move || {
            let tls_dir = tls_dir.clone();
            let cert_hosts = cert_hosts.clone();
            let now_ms = tls_clock.now_ms();
            Box::pin(async move {
                let identity = load_or_create_tls_identity(&TlsIdentityOptions::new(&tls_dir, &cert_hosts, now_ms))
                    .map_err(|e| e.to_string())?;
                let body: String =
                    identity.ca_certificate.lines().filter(|line| !line.starts_with("-----")).map(str::trim).collect();
                let der = base64::engine::general_purpose::STANDARD.decode(body).map_err(|e| e.to_string())?;
                Ok(ServedIdentity {
                    server_config: aiden_remote_tls::server_config(&identity).map_err(|e| e.to_string())?,
                    server_spki_sha256: identity.server_spki_sha256,
                    ca_certificate_der_base64: base64::engine::general_purpose::STANDARD.encode(der),
                })
            }) as BoxFut<'static, Result<ServedIdentity, String>>
        });

        let owners = Arc::new(WorkspaceOwnerRegistry::new());
        let home_dir_str =
            aiden_profile::home_dir(env).unwrap_or_else(|| agent_dir.to_path_buf()).to_string_lossy().into_owned();
        let roots_clock = Arc::clone(&clock);
        let roots = Arc::new(ApprovedRootService::new(
            Arc::clone(&state) as Arc<dyn aiden_remote_host::approved_roots::ApprovedRootStore>,
            Arc::new(SystemFilesystem),
            Arc::new(move || roots_clock.now_ms()),
            Arc::clone(&random),
            Arc::new(move || home_dir_str.clone()),
        ));

        let streams_clock = Arc::clone(&clock);
        let cancel_chats = Arc::clone(&daemon_chats);
        let approve_chats = Arc::clone(&daemon_chats);
        let stream_journal_path = agent_dir.join("remote-streams.json");
        let persisted_archive: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let persist_path = stream_journal_path.clone();
        let persist_archive_ref = Arc::clone(&persisted_archive);
        let persist_journal: Arc<dyn Fn(JournalWrite) -> BoxFut<'static, HostResult<()>> + Send + Sync> =
            Arc::new(move |write: JournalWrite| {
                let path = persist_path.clone();
                let archive_ref = Arc::clone(&persist_archive_ref);
                Box::pin(async move {
                    let live_serde = aiden_json_to_serde(&write.live);
                    let live_streams = live_serde.get("streams").and_then(Value::as_array).cloned().unwrap_or_default();
                    let archive_streams = {
                        let mut guard = archive_ref.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some(ref arch) = write.archive {
                            let arch_serde = aiden_json_to_serde(arch);
                            *guard = arch_serde.get("streams").and_then(Value::as_array).cloned().unwrap_or_default();
                        }
                        guard.clone()
                    };
                    let mut combined = live_streams;
                    combined.extend(archive_streams);
                    let mut doc = json!({ "version": 1, "streams": combined });
                    if let Some(turns) = live_serde.get("turns")
                        && let Some(obj) = doc.as_object_mut()
                    {
                        obj.insert("turns".to_owned(), turns.clone());
                    }
                    atomic_json(&path, &doc).map_err(HostError::msg)?;
                    Ok(())
                })
            });
        let make_stream_options = |snapshot: Option<aiden_json::Value>| -> StreamOptions {
            let clk = Arc::clone(&streams_clock);
            let cc = Arc::clone(&cancel_chats);
            let ac = Arc::clone(&approve_chats);
            StreamOptions {
                now: Arc::new(move || clk.now_ms()),
                cancel: Arc::new(move |stream_id, owner| cc.cancel(stream_id, owner)),
                approve: Arc::new(move |approval_id, decision, owner, _scope| {
                    let mapped = match decision {
                        ApprovalDecision::Allow => DaemonApprovalDecision::Allow,
                        ApprovalDecision::Deny => DaemonApprovalDecision::Deny,
                    };
                    ac.approve(approval_id, mapped, owner)
                }),
                snapshot,
                persist: Some(Arc::clone(&persist_journal)),
                persist_coalesce_ms: 50,
                idempotency: None,
                notify_chat_changed: None,
                notify_approval_changed: None,
                is_chat_audience: Arc::new(|device_id: &str| device_id.starts_with("chat:")),
                approval_lifetime_ms: None,
                respond_question: None,
                submit_input: None,
                approval_can_allow: None,
            }
        };
        let streams = if stream_journal_path.exists() {
            let raw = fs::read_to_string(&stream_journal_path).ok();
            let parsed = raw.as_deref().and_then(|s| aiden_json::parse(s).ok());
            match parsed.and_then(|snap| StreamService::new(make_stream_options(Some(snap))).ok()) {
                Some(svc) => svc,
                None => {
                    let rescue = agent_dir.join(format!("remote-streams.json.invalid-{}", clock.now_ms()));
                    drop(fs::rename(&stream_journal_path, &rescue));
                    drop(atomic_json(&stream_journal_path, &json!({ "version": 1, "streams": [] })));
                    StreamService::new(make_stream_options(None)).map_err(|e| e.to_string())?
                }
            }
        } else {
            StreamService::new(make_stream_options(None)).map_err(|e| e.to_string())?
        };

        // Live server analytics reporter shared by ChatService and loopback `/mcp`.
        let analytics_for_mcp: AnalyticsReport = Arc::new(|event: &str, props: serde_json::Value| {
            let mut obj = aiden_json::Object::new();
            if let Some(map) = props.as_object() {
                for (k, v) in map {
                    if let Ok(parsed) = aiden_json::parse(&v.to_string()) {
                        obj.insert(k.as_str(), parsed);
                    }
                }
            }
            report_analytics_event(event, Some(&obj));
        });

        let models_port: Arc<dyn ModelsPort> = Arc::new(daemon_chats.remote_models());
        let chat_clock = Arc::clone(&clock);
        let now_fn: Arc<dyn Fn() -> i64 + Send + Sync> = {
            let c = Arc::clone(&clock);
            Arc::new(move || c.now_ms())
        };
        let now_f64: Arc<dyn Fn() -> f64 + Send + Sync> = {
            let c = Arc::clone(&clock);
            Arc::new(move || c.now_ms() as f64)
        };
        let remote_run_journal = Arc::new(RemoteRunRegistry::new(HostRunOptions::new(Arc::clone(&now_f64))));
        let attention_runs: Arc<Mutex<HashMap<String, LiveAttentionEntry>>> = Arc::new(Mutex::new(HashMap::new()));
        let turn_runner: Arc<dyn TurnRunner> = Arc::new(CliDaemonTurnRunner {
            chats: Arc::clone(&daemon_chats),
            workspaces: Arc::clone(&workspaces),
            remote_run_journal: Arc::clone(&remote_run_journal),
            attention_runs: Arc::clone(&attention_runs),
            clock: Arc::clone(&clock),
        });
        type InboxListenerList = Arc<Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>>;
        let inbox_listeners: InboxListenerList = Arc::new(Mutex::new(Vec::new()));
        let notify_inbox = {
            let listeners = Arc::clone(&inbox_listeners);
            Arc::new(move || {
                let cbs: Vec<_> = listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
                for cb in cbs {
                    cb();
                }
            })
        };
        let read_markers = Arc::new(ChatReadMarkerStore::new(
            agent_dir,
            Some(Arc::clone(&clock)),
            Some({
                let notify = Arc::clone(&notify_inbox);
                Arc::new(move |_| notify())
            }),
        ));
        drop(read_markers.snapshot());
        let triage = Arc::new(ChatTriageStore::new(
            agent_dir,
            Some(Arc::clone(&clock)),
            Some({
                let notify = Arc::clone(&notify_inbox);
                Arc::new(move |_| notify())
            }),
        ));
        drop(triage.start());
        let triage_wake = wake_triage_on_attention(
            Arc::new(JournalAttentionSource(Arc::clone(&remote_run_journal))),
            Arc::clone(&triage),
        );
        let effects_for_delete =
            Arc::new(aiden_agent_runtime::effects::EffectStore::open(agent_dir, Arc::clone(&clock)));
        effects_for_delete.initialize().map_err(|e| e.to_string())?;
        let rt_handle_for_delete = tokio::runtime::Handle::current();
        let gated_store: Arc<dyn aiden_remote_server::chats::ChatBackend> = Arc::new(PreCancelChats {
            store: Arc::clone(&daemon_chats.chat_store),
            gate: Arc::clone(&daemon_chats.deletion),
            daemon_chats: Arc::clone(&daemon_chats),
            background_subagents: Arc::clone(&background_subagents),
            effects: Arc::clone(&effects_for_delete),
            agent_dir: agent_dir.to_path_buf(),
            stderr: Arc::clone(&stderr),
            rt_handle: rt_handle_for_delete,
        });

        let remote_chats = Arc::new(
            ChatService::new(ChatServiceDeps {
                store: gated_store,
                streams: streams.clone(),
                models: Arc::clone(&models_port),
                turns: Arc::clone(&turn_runner),
                now: Arc::new(move || chat_clock.now_ms()),
                random: Arc::clone(&random),
                uuid: Arc::new(|| uuid::Uuid::new_v4().to_string()),
            })
            .map_err(|e| e.to_string())?
            .with_summary_sources(SummarySources {
                title_pending: Arc::new(|_: &str| false),
                active: {
                    let journal = Arc::clone(&remote_run_journal);
                    let chats_c = Arc::clone(&daemon_chats);
                    Arc::new(move || {
                        let mut set: HashSet<String> =
                            journal.list().into_iter().filter(|r| !r.state.is_terminal()).map(|r| r.chat_id).collect();
                        for r in chats_c.runs.list() {
                            if !r.state.is_terminal() {
                                set.insert(r.chat_id);
                            }
                        }
                        set
                    })
                },
                approvals: {
                    let journal = Arc::clone(&remote_run_journal);
                    let chats_c = Arc::clone(&daemon_chats);
                    Arc::new(move || {
                        let mut set: HashSet<String> = journal
                            .list()
                            .into_iter()
                            .filter(|r| !r.pending_approval_ids.is_empty())
                            .map(|r| r.chat_id)
                            .collect();
                        for r in chats_c.runs.list() {
                            if !r.pending_approval_ids.is_empty() {
                                set.insert(r.chat_id);
                            }
                        }
                        set
                    })
                },
                inputs: Arc::new(HashSet::new),
                run_times: {
                    let attn = Arc::clone(&attention_runs);
                    Arc::new(move |chat_id: &str| {
                        let guard = attn.lock().unwrap_or_else(PoisonError::into_inner);
                        guard.get(chat_id).map(|entry| aiden_remote_host::chats::RunTimes {
                            run_started_at: Some(entry.run_started_at),
                            attention_since: entry.attention_since,
                        })
                    })
                },
                markers: Some(read_markers),
                triage: Some(triage),
            })
            .with_forks(ForkDeps {
                service: Arc::new(
                    StoreForks::new(
                        Arc::clone(&daemon_chats.chat_store),
                        {
                            let chats_c = Arc::clone(&daemon_chats);
                            Arc::new(move |chat_id: &str| {
                                !chats_c.deletion.is_deleting(chat_id) && !chats_c.is_chat_busy(chat_id)
                            })
                        },
                        {
                            let ws = Arc::clone(&workspaces);
                            Arc::new(move |workspace_id: &str| matches!(ws.get_record(workspace_id), Ok(Some(_))))
                        },
                    )
                    .with_continue({
                        let ws = Arc::clone(&workspaces);
                        Arc::new(move |workspace_id: &str| {
                            ws.get_record(workspace_id).ok().flatten().is_some_and(|r| {
                                workspace_folder_missing(&aiden_json::Value::Object(r.to_remote_object()))
                            })
                        })
                    }),
                ),
                admit_workspace: Arc::new(|_: &str| WorkspaceAdmission {
                    is_aborted: Box::new(|| false),
                    release: Box::new(|| {}),
                }),
                summaries: None,
            })
            .with_device_is_outside_app({
                let reg = Arc::clone(&state);
                Arc::new(move |device_id: &str| {
                    let reg = Arc::clone(&reg);
                    let id = device_id.to_owned();
                    Box::pin(async move {
                        reg.snapshot().await.is_ok_and(|doc| {
                            doc.devices.iter().find(|d| d.id == id).is_some_and(|d| d.device_type == DeviceType::Agent)
                        })
                    })
                })
            })
            .with_analytics(ChatAnalytics {
                device_reports: Some({
                    let reg = Arc::clone(&state);
                    Arc::new(move |device_id: &str| {
                        let reg = Arc::clone(&reg);
                        let id = device_id.to_owned();
                        Box::pin(async move {
                            reg.snapshot().await.map_or(true, |doc| {
                                doc.devices
                                    .iter()
                                    .find(|d| d.id == id)
                                    .is_some_and(|d| d.device_type != DeviceType::Agent)
                            })
                        })
                    })
                }),
                device_is_peer: Some({
                    let reg = Arc::clone(&state);
                    Arc::new(move |device_id: &str| {
                        let reg = Arc::clone(&reg);
                        let id = device_id.to_owned();
                        Box::pin(async move {
                            reg.snapshot().await.is_ok_and(|doc| {
                                doc.devices
                                    .iter()
                                    .find(|d| d.id == id)
                                    .is_some_and(|d| matches!(d.device_type, DeviceType::Mac | DeviceType::Linux))
                            })
                        })
                    })
                }),
                is_folder_workspace: Some({
                    let ws = Arc::clone(&workspaces);
                    Arc::new(move |workspace_id: &str| {
                        let is_folder =
                            ws.get_record(workspace_id).ok().flatten().is_some_and(|r| !r.folder_path.is_empty());
                        Box::pin(async move { is_folder })
                    })
                }),
                sink: Some({
                    let report = Arc::clone(&analytics_for_mcp);
                    Arc::new(move |facts: SentMessageFacts| {
                        report(
                            "chat_message_sent",
                            json!({
                                "origin": facts.origin.as_str(),
                                "in_workspace": facts.in_workspace,
                                "thinking_level": facts.thinking_level,
                            }),
                        );
                    })
                }),
                skill: None,
            })
            .with_workspace_folder_refusal({
                let ws = Arc::clone(&workspaces);
                Arc::new(move |workspace_id: &str| {
                    let refusal = ws.get_record(workspace_id).ok().flatten().and_then(|record| {
                        let val = aiden_json::Value::Object(record.to_remote_object());
                        workspace_folder_remote_refusal(&val, WorkspaceFolderRefusalHost::Server)
                    });
                    Box::pin(async move { refusal })
                })
            })
            .with_continue_in_new_chat({
                let reg = Arc::clone(&state);
                Arc::new(move |device_id: &str| {
                    let reg = Arc::clone(&reg);
                    let id = device_id.to_owned();
                    Box::pin(async move { reg.device_has_capability(&id, Capability::ChatContinueInNewChat).await })
                })
            })
            .with_bots(bots.chat_bots_port()),
        );

        let remote_bots = bots.remote_bot_service(Arc::clone(&clock), Arc::clone(&random))?;

        let host_feed = Arc::new(HostFeedService::new(HostFeedOptions {
            source: Arc::new(aiden_remote_host::workspace_application::ClosureHostFeedSource::new({
                let chats = Arc::clone(&remote_chats);
                let ws = Arc::clone(&workspaces);
                Arc::new(move || {
                    let (summaries, bot_chat_ids) = chats.host_feed_chats()?;
                    let ws_list = ws
                        .list_records()
                        .map_err(HostError::msg)?
                        .into_iter()
                        .map(|r| {
                            aiden_remote_host::workspaces::project_workspace(
                                &r.to_remote_object(),
                                ApprovalMode::Ask,
                                None,
                            )
                        })
                        .collect();
                    Ok(HostFeedState {
                        summaries,
                        bot_chat_ids,
                        workspaces: ws_list,
                        bots: Vec::new(),
                        handoff_bots: None,
                    })
                })
            })),
            now: Arc::clone(&now_fn),
            heartbeat_ms: Some(15_000),
            drain_timeout_ms: None,
            debounce_ms: Some(10),
            max_events: None,
            max_bytes: None,
            snapshot_chunk_bytes: None,
            epoch: None,
            attention_summary: Some({
                let journal = Arc::clone(&remote_run_journal);
                let attn = Arc::clone(&attention_runs);
                Arc::new(move |run_id: &str| {
                    let run = journal.summary(run_id)?;
                    attn.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(&run.chat_id)
                        .and_then(|e| e.summary.clone())
                })
            }),
            live_runs: Some({
                let journal = Arc::clone(&remote_run_journal);
                Arc::new(move || {
                    journal
                        .list()
                        .into_iter()
                        .map(|r| FeedLiveRun {
                            chat_id: r.chat_id,
                            run_id: r.run_id,
                            state: r.state.as_str().to_owned(),
                        })
                        .collect()
                })
            }),
        }));
        {
            let feed = Arc::clone(&host_feed);
            inbox_listeners.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::new(move || feed.invalidate()));
        }
        let chat_index_sub = {
            let feed = Arc::clone(&host_feed);
            daemon_chats.chat_store.on_index_changed(move || feed.invalidate())
        };
        let run_change_detach = remote_run_journal.on_change({
            let feed = Arc::clone(&host_feed);
            Arc::new(move |summary, removed| {
                feed.note_run(summary, removed);
                feed.invalidate();
            })
        });

        let host_runs = Arc::new(HostRunService::new(HostRunServiceOptions {
            registry: Arc::clone(&remote_run_journal),
            controls: HostRunControls {
                cancel: {
                    let chats_c = Arc::clone(&daemon_chats);
                    Arc::new(move |run_id: &str| chats_c.cancel_run(run_id))
                },
                approve: {
                    let streams_c = streams.clone();
                    let chats_c = Arc::clone(&daemon_chats);
                    let journal_c = Arc::clone(&remote_run_journal);
                    let attn_c = Arc::clone(&attention_runs);
                    Arc::new(
                        move |_run_id: &str,
                              chat_id: &str,
                              approval_id: &str,
                              allow: bool,
                              scope: Option<ToolApprovalScope>| {
                            if scope.is_some_and(|s| s != ToolApprovalScope::Once) {
                                return false;
                            }
                            let decision = if allow { ApprovalDecision::Allow } else { ApprovalDecision::Deny };
                            let mapped =
                                if allow { DaemonApprovalDecision::Allow } else { DaemonApprovalDecision::Deny };
                            let ok = streams_c.respond_approval_from_host(chat_id, approval_id, decision, None)
                                || chats_c.approve_as_host(approval_id, mapped);
                            if ok {
                                if let Some(entry) =
                                    attn_c.lock().unwrap_or_else(PoisonError::into_inner).get_mut(chat_id)
                                {
                                    entry.attention_since = None;
                                    entry.summary = None;
                                }
                                let res = if allow {
                                    HostRunPromptResolution::Approval { decision: "allow" }
                                } else {
                                    HostRunPromptResolution::Approval { decision: "deny" }
                                };
                                journal_c.resolve_attention(approval_id, Some(res));
                            }
                            ok
                        },
                    )
                },
                answer: Arc::new(|_, _, _, _| AskOutcome::Rejected),
                admit_input: Arc::new(|_, _, _, _| {
                    Box::pin(async {
                        Ok(InputAdmission {
                            admitted: false,
                            queue: None,
                            reason: Some("run_not_active".to_owned()),
                            committed: false,
                            message_id: None,
                        })
                    })
                }),
            },
            now: Arc::clone(&now_f64),
            idempotency_ttl_ms: 300_000.0,
        }));

        let instance_id = state.snapshot().await.map_err(|e| e.to_string())?.instance_id;
        let progress = Arc::new(
            ChatProgressService::new(
                ChatProgressPorts {
                    instance_id: instance_id.clone(),
                    authorize: {
                        let acquire: AcquireAuthorization = {
                            let reg = Arc::clone(&state);
                            Arc::new(move |device_id: &str| {
                                reg.acquire_device_authorization(device_id, false)
                                    .map(|held| Box::new(move || drop(held)) as ReleaseAuthorization)
                                    .map_err(|e| HostError::msg(e.to_string()))
                            })
                        };
                        let device: DeviceLookup = {
                            let reg = Arc::clone(&state);
                            Arc::new(move |device_id: &str| {
                                let reg = Arc::clone(&reg);
                                let id = device_id.to_owned();
                                Box::pin(async move {
                                    let snap = reg.snapshot().await.map_err(|e| HostError::msg(e.to_string()))?;
                                    Ok(snap.devices.iter().find(|entry| entry.id == id).map(|entry| {
                                        ProgressAuthorizeDevice {
                                            id: entry.id.clone(),
                                            revoked_at: entry.revoked_at.map(|m| m as f64),
                                            capabilities: entry.capabilities.clone(),
                                            accepts_progress_capabilities: entry.accepts_progress_capabilities,
                                        }
                                    }))
                                })
                            })
                        };
                        let chat_store_meta = Arc::clone(&daemon_chats.chat_store);
                        let chat_store_read = Arc::clone(&daemon_chats.chat_store);
                        let remote_chats_auth = Arc::clone(&remote_chats);
                        let authorizer = Arc::new(ChatProgressAuthorizer::new(ChatProgressAuthorizePorts {
                            acquire_device_authorization: acquire,
                            device,
                            chat_metadata: Arc::new(move || {
                                let store = Arc::clone(&chat_store_meta);
                                Box::pin(async move {
                                    let meta =
                                        store.list_summary_metadata().map_err(|e| HostError::msg(e.to_string()))?;
                                    Ok(meta
                                        .iter()
                                        .map(aiden_remote_host::chat_progress_authorize::progress_chat_meta)
                                        .collect())
                                })
                                    as BoxFut<
                                        'static,
                                        HostResult<Vec<aiden_remote_host::chat_progress_authorize::ProgressChatMeta>>,
                                    >
                            }),
                            read_chat: Arc::new(move |chat_id: String| {
                                let store = Arc::clone(&chat_store_read);
                                Box::pin(async move {
                                    let chat = store.get(&chat_id).map_err(|e| HostError::msg(e.to_string()))?;
                                    Ok(chat.map(aiden_json::Value::Object))
                                })
                                    as BoxFut<'static, HostResult<Option<aiden_json::Value>>>
                            }),
                            authorize_retained_bot_chat: Arc::new(
                                move |device_id: String, chat_id: String, bot_id: String| {
                                    let chats = Arc::clone(&remote_chats_auth);
                                    Box::pin(async move {
                                        Ok(chats
                                            .authorize_retained_bot_chat(RetainedBotChatRequest {
                                                device_id,
                                                chat_id,
                                                bot_id,
                                                access: ChatAccess::Read,
                                                host_owner: false,
                                            })
                                            .await)
                                    }) as BoxFut<'static, HostResult<bool>>
                                },
                            ),
                            events: Arc::clone(&progress_events),
                        }));
                        Arc::new(move |device_id: String, chat_id: String, capability| {
                            let authorizer = Arc::clone(&authorizer);
                            Box::pin(async move { authorizer.authorize(&device_id, &chat_id, capability).await })
                        })
                    },
                    app_controls_enabled: None,
                    read_todo: Arc::new(|chat_id: String| {
                        Box::pin(async move {
                            Ok(aiden_json::json!({
                                "version": 1,
                                "chatId": chat_id,
                                "availability": "unavailable",
                                "unavailableReason": "storage_not_enabled",
                                "tasks": [],
                            }))
                        })
                    }),
                    events: Arc::clone(&progress_events),
                    now: Arc::clone(&now_f64),
                },
                uuid::Uuid::new_v4().to_string(),
            )
            .with_agent_ports(AgentProgressPorts {
                read_agents: Some({
                    let bg = Arc::clone(&background_subagents);
                    Arc::new(move |chat_id: String| {
                        let bg = Arc::clone(&bg);
                        Box::pin(async move {
                            let snaps = bg.list_by_chat(&chat_id).await.map_err(HostError::msg)?;
                            let values: Vec<aiden_json::Value> = snaps
                                .into_iter()
                                .filter_map(|s| serde_json::to_string(&s).ok())
                                .filter_map(|raw| aiden_json::parse(&raw).ok())
                                .collect();
                            Ok(AgentSnapshotList::Untrusted(values))
                        })
                    })
                }),
                stop_agent: Some({
                    let bg = Arc::clone(&background_subagents);
                    let store = Arc::clone(&daemon_chats.chat_store);
                    Arc::new(move |chat_id: String, run_id: String| {
                        let bg = Arc::clone(&bg);
                        let store = Arc::clone(&store);
                        Box::pin(async move {
                            let Some(chat) = store.get(&chat_id).map_err(|e| HostError::msg(e.to_string()))? else {
                                return Ok(false);
                            };
                            let ws_id =
                                chat.get("workspaceId").and_then(aiden_json::Value::as_str).unwrap_or("").to_owned();
                            Ok(bg
                                .manage_for_chat(&chat_id, &ws_id, &run_id, BackgroundManagementAction::Stop, None)
                                .await
                                .is_ok())
                        })
                    })
                }),
                steer_agent: Some({
                    let bg = Arc::clone(&background_subagents);
                    let store = Arc::clone(&daemon_chats.chat_store);
                    Arc::new(move |chat_id: String, run_id: String, instruction: String| {
                        let bg = Arc::clone(&bg);
                        let store = Arc::clone(&store);
                        Box::pin(async move {
                            let Some(chat) = store.get(&chat_id).map_err(|e| HostError::msg(e.to_string()))? else {
                                return Ok(false);
                            };
                            let ws_id =
                                chat.get("workspaceId").and_then(aiden_json::Value::as_str).unwrap_or("").to_owned();
                            bg.manage_for_chat(
                                &chat_id,
                                &ws_id,
                                &run_id,
                                BackgroundManagementAction::Steer,
                                Some(instruction),
                            )
                            .await
                            .map_err(HostError::msg)?;
                            Ok(true)
                        })
                    })
                }),
                discard_agent_worktree: Some({
                    let bg = Arc::clone(&background_subagents);
                    let store = Arc::clone(&daemon_chats.chat_store);
                    Arc::new(move |chat_id: String, run_id: String, confirmed: bool| {
                        let bg = Arc::clone(&bg);
                        let store = Arc::clone(&store);
                        Box::pin(async move {
                            let Some(chat) = store.get(&chat_id).map_err(|e| HostError::msg(e.to_string()))? else {
                                return Ok(false);
                            };
                            let ws_id =
                                chat.get("workspaceId").and_then(aiden_json::Value::as_str).unwrap_or("").to_owned();
                            bg.discard_worktree(&run_id, &chat_id, &ws_id, confirmed).await.map_err(HostError::msg)?;
                            Ok(true)
                        })
                    })
                }),
                read_agent_questions: Some({
                    let bg = Arc::clone(&background_subagents);
                    Arc::new(move |chat_id: String| {
                        let bg = Arc::clone(&bg);
                        Box::pin(async move {
                            Ok(bg
                                .list_pending_escalations(&chat_id)
                                .into_iter()
                                .map(|e| PendingAgentQuestion {
                                    escalation_id: e.escalation_id,
                                    run_id: e.run_id,
                                    chat_id: e.chat_id,
                                    workspace_id: e.workspace_id,
                                    kind: match e.kind {
                                        SubagentEscalationBlockingKind::NeedDecision => "need_decision".to_owned(),
                                        SubagentEscalationBlockingKind::InterviewRequest => {
                                            "interview_request".to_owned()
                                        }
                                    },
                                    summary: e.summary,
                                    options: e.options,
                                    created_at: e.created_at as f64,
                                    expires_at: e.expires_at as f64,
                                })
                                .collect())
                        })
                    })
                }),
                answer_agent_question: Some({
                    let bg = Arc::clone(&background_subagents);
                    let store = Arc::clone(&daemon_chats.chat_store);
                    let ws = Arc::clone(&workspaces);
                    Arc::new(move |chat_id: String, run_id: String, question_id: String, reply: String| {
                        let bg = Arc::clone(&bg);
                        let store = Arc::clone(&store);
                        let ws = Arc::clone(&ws);
                        Box::pin(async move {
                            let chat = store.get(&chat_id).map_err(|e| HostError::msg(e.to_string()))?.map(|obj| {
                                CliRemoteQuestionChat {
                                    id: obj.get("id").and_then(aiden_json::Value::as_str).unwrap_or("").to_owned(),
                                    workspace_id: obj
                                        .get("workspaceId")
                                        .and_then(aiden_json::Value::as_str)
                                        .map(str::to_owned),
                                    bot_id: obj.get("botId").and_then(aiden_json::Value::as_str).map(str::to_owned),
                                    ephemeral: obj
                                        .get("ephemeral")
                                        .and_then(aiden_json::Value::as_bool)
                                        .unwrap_or(false),
                                    has_owner: obj.get("owner").is_some_and(|v| !v.is_null()),
                                }
                            });
                            let ws_perm = chat
                                .as_ref()
                                .and_then(|c| c.workspace_id.as_deref())
                                .and_then(|ws_id| ws.get_record(ws_id).ok().flatten())
                                .map(|rec| rec.access);
                            Ok(answer_cli_remote_agent_question(
                                &chat_id,
                                &run_id,
                                &question_id,
                                &reply,
                                chat.as_ref(),
                                ws_perm.as_deref(),
                                |w| w.unwrap_or("").to_owned(),
                                |c, w, r, e, rep| bg.answer_escalation(c, w, r, e, rep),
                            ))
                        })
                    })
                }),
                resume_workflow: None,
                ..AgentProgressPorts::default()
            }),
        );

        let ledger = IdempotencyLedger::new(
            None,
            LedgerOptions::new(
                {
                    let c = Arc::clone(&clock);
                    Arc::new(move || c.now_ms())
                },
                {
                    let r = Arc::clone(&random);
                    Arc::new(move || format!("op_{}", r.bytes(24).map(|b| b64url(&b)).unwrap_or_default()))
                },
            ),
        )
        .map_err(|e| format!("{e:?}"))?;

        let browser_clock = Arc::clone(&clock);
        let browser = Arc::new(RemoteWorkspaceBrowserService::new(BrowserOptions {
            instance_id,
            roots: Arc::new(StateApprovedRootsPort {
                agent_dir: agent_dir.to_path_buf(),
                approval_store: agent_dir.to_path_buf(),
            }),
            handles: Arc::new(HandleStore::new()),
            filesystem: Arc::new(SystemFilesystem),
            now: Arc::new(move || browser_clock.now_ms()),
        }));

        let feed_for_ws = Arc::clone(&host_feed);
        let feed_for_lifecycle = Arc::clone(&host_feed);
        let workspace_service = Arc::new(RemoteWorkspaceService::new(WorkspaceServiceOptions {
            application: Arc::clone(&workspaces) as Arc<dyn WorkspaceApplicationPort>,
            selection: Some(Arc::clone(&browser) as Arc<dyn aiden_remote_host::workspaces::WorkspaceSelectionPort>),
            clone: None,
            idempotency: ledger,
            persist_idempotency: None,
            approval_mode: Arc::new(|| ApprovalMode::Ask),
            notify_changed: Some(Arc::new(move || feed_for_ws.invalidate())),
            git_summaries: None,
            is_workspace_hidden: None,
            filter_visible_workspaces: None,
            supports_clone: false,
            lifecycle: Some(Arc::new(CliWorkspaceLifecycle {
                on_change: Arc::new(move || feed_for_lifecycle.invalidate()),
            })),
        }));

        let schedule_port = build_cli_remote_schedule_port(
            Arc::clone(&scheduler),
            Arc::clone(&workspaces),
            agent_dir.to_path_buf(),
            env.clone(),
            Arc::clone(&now_fn),
        );
        let memory_settings: Arc<dyn MemorySettingsPort> =
            Arc::new(aiden_remote_host::memory_settings::MemorySettingsService::new(
                Arc::new(CliMemorySettingsStore { path: agent_dir.join("aiden.json") }),
                Arc::new(|| {}),
            ));

        let usage_source: Arc<dyn UsageSource> = Arc::new(CliUsageSource { agent_dir: agent_dir.to_path_buf() });
        let api_workspaces = Arc::clone(&workspaces);
        let api_chats = Arc::clone(&remote_chats);
        let api_streams = streams.clone();
        let api_models = Arc::clone(&models_port);
        let api_usage = Arc::clone(&usage_source);
        let workspace_api = memoize_workspace_api(Arc::new(move |_instance_id: String| {
            let api_workspaces = Arc::clone(&api_workspaces);
            let api_chats = Arc::clone(&api_chats);
            let api_streams = api_streams.clone();
            let api_models = Arc::clone(&api_models);
            let api_usage = Arc::clone(&api_usage);
            Box::pin(async move {
                let settle_streams = api_streams.clone();
                Ok(RemoteApi {
                    chats: Some(api_chats),
                    streams: Some(api_streams),
                    workspaces: Some(api_workspaces as Arc<dyn WorkspacesPort>),
                    models: Some(api_models),
                    usage: Some(api_usage),
                    settle: Some(Arc::new(move || {
                        let s = settle_streams.clone();
                        Box::pin(async move {
                            drop(s.settle_persistence().await);
                        })
                    })),
                })
            })
        }));

        let health_platform = if cfg!(target_os = "macos") {
            "mac"
        } else if cfg!(windows) {
            "windows"
        } else {
            "linux"
        };
        let host_platform = if cfg!(target_os = "macos") {
            "darwin"
        } else if cfg!(target_os = "linux") {
            "linux"
        } else {
            "other"
        };
        let now_clock = Arc::clone(&clock);
        let candidates_fn = port_candidates
            .map(|candidates| Arc::new(move |_: u32| candidates.clone()) as Arc<dyn Fn(u32) -> Vec<u32> + Send + Sync>);
        let service = Arc::new(RemoteAccessService::new(RemoteAccessOptions {
            state: Arc::clone(&state),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            hostname: names.endpoint,
            platform: Some(health_platform.to_owned()),
            host_platform,
            host_kind: "server",
            load_identity,
            resolve_endpoint_pin: None,
            tailscale: Arc::clone(&tailscale),
            bonjour,
            workspace_api: Some(workspace_api),
            port_candidates: candidates_fn,
            after_listener_bound: None,
            lan_bind: bind_mode.unwrap_or(BindMode::Wildcard),
            now: Arc::new(move || now_clock.now_ms()),
            random: Arc::clone(&random),
            log: Arc::new(|_| {}),
            sse: SseTiming::default(),
        }));
        service.set_router_extensions(RouterExtensions {
            features: Some(ServerFeatureSupport {
                chat_summaries: true,
                read_state: true,
                triage: true,
                tasks: true,
                agents: true,
                agent_interrupt: true,
                messages_window: true,
                fork: true,
                host_events: true,
                runs: true,
                inbox_signals: true,
                ..ServerFeatureSupport::default()
            }),
            all_legacy_capabilities: true,
            progress: vec![
                Capability::TasksRead,
                Capability::AgentsRead,
                Capability::AgentsBackgroundV1,
                Capability::AgentsControlV1,
                Capability::AgentsQuestionsV1,
                Capability::AgentsWorkflowsV1,
            ],
            opt_ins: vec![Capability::ChatContinueInNewChat],
            workspaces: Some(workspace_service),
            workspace_browser: Some(browser),
            schedules: Some(schedule_port),
            host_feed_live: Some(Arc::clone(&host_feed)),
            host_runs: Some(Arc::clone(&host_runs) as Arc<dyn HostRunsPort>),
            progress_port: Some(Arc::new(CliChatProgressPort { service: Arc::clone(&progress) })),
            memory_settings: Some(memory_settings),
            bots: RemoteBotsExtensions {
                bots: Some(remote_bots),
                sessions: bots.is_durable_enabled().then(|| bots.remote_bot_sessions()),
                needs_you: Some({
                    let signals = bots.signals().clone();
                    Arc::new(move |ids: Vec<String>| {
                        let signals = signals.clone();
                        Box::pin(async move { Ok(signals.bot_needs_you(&ids).await) })
                    })
                }),
                recency: Some({
                    let signals = bots.signals().clone();
                    Arc::new(move |ids: Vec<String>| {
                        let signals = signals.clone();
                        Box::pin(async move {
                            let map = signals.bot_recency(&ids).await;
                            let converted = map
                                .into_iter()
                                .map(|(k, v)| {
                                    let last_active_at = v.get("lastActiveAt").and_then(Value::as_f64);
                                    let last_turn_end = v
                                        .get("lastTurnEnd")
                                        .filter(|e| e.get("kind").and_then(Value::as_str) != Some("completed"))
                                        .map(serde_to_aiden_json);
                                    (k, BotRecency { last_active_at, last_turn_end })
                                })
                                .collect();
                            Ok(converted)
                        })
                    })
                }),
                ..RemoteBotsExtensions::default()
            },
            ..RouterExtensions::default()
        });

        let provenance = AidenMcpProvenanceLog::open(agent_dir);
        let mcp_services: Arc<dyn AidenMcpServices> = Arc::new(RemoteMcpServices {
            workspaces: Arc::clone(&workspaces) as Arc<dyn WorkspacesPort>,
            chats: Arc::clone(&remote_chats),
            streams: streams.clone(),
        });
        let reg_for_auth = Arc::clone(&state);
        let reg_for_name = Arc::clone(&state);
        let mcp_clock = Arc::clone(&clock);
        let tool_runner = Arc::new(AidenMcpToolRunner::new(AidenMcpToolDependencies {
            services: Arc::new(move || {
                let svc = Arc::clone(&mcp_services);
                Box::pin(async move { Ok(svc) })
            }),
            acquire_authorization: Arc::new(move |app_id: &str, tracks_mutation_drain: bool| {
                reg_for_auth
                    .acquire_device_authorization(app_id, tracks_mutation_drain)
                    .map(|held| Box::new(move || drop(held)) as Box<dyn FnOnce() + Send>)
                    .map_err(|e| e.to_string())
            }),
            record_provenance: Some(Arc::new(move |chat_id: String, entry| {
                let prov = provenance.clone();
                Box::pin(async move {
                    drop(prov.record(&chat_id, entry).await);
                })
            })),
            host_name: Arc::new(move || {
                let reg = Arc::clone(&reg_for_name);
                Box::pin(
                    async move { reg.snapshot().await.map_or_else(|_| "Aiden CLI".to_owned(), |d| d.display_name) },
                )
            }),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            now: Some(Arc::new(move || mcp_clock.now_ms())),
            limits: Some(aiden_mcp_server::AidenMcpLimits::default()),
            analytics: Some(Arc::clone(&analytics_for_mcp)),
        }));
        let mcp_state = Arc::new(RegistryMcpStateStore {
            registry: Arc::clone(&state),
            revoke: {
                let state_c = Arc::clone(&state);
                let streams_c = streams.clone();
                let chats_c = Arc::clone(&remote_chats);
                let owners_c = Arc::clone(&owners);
                let host_feed_c = Arc::clone(&host_feed);
                let host_runs_c = Arc::clone(&host_runs);
                let progress_c = Arc::clone(&progress);
                let daemon_chats_c = Arc::clone(&daemon_chats);
                let bots_c = Arc::clone(&bots);
                let stderr_c = Arc::clone(&stderr);
                Arc::new(move |device_id: String| {
                    let state_c = Arc::clone(&state_c);
                    let streams_c = streams_c.clone();
                    let chats_c = Arc::clone(&chats_c);
                    let owners_c = Arc::clone(&owners_c);
                    let host_feed_c = Arc::clone(&host_feed_c);
                    let host_runs_c = Arc::clone(&host_runs_c);
                    let progress_c = Arc::clone(&progress_c);
                    let daemon_chats_c = Arc::clone(&daemon_chats_c);
                    let bots_c = Arc::clone(&bots_c);
                    let stderr_c = Arc::clone(&stderr_c);
                    Box::pin(async move {
                        revoke_device_runtime(
                            RevokeDeviceDeps {
                                state: &state_c,
                                streams: &streams_c,
                                remote_chats: &chats_c,
                                owners: &owners_c,
                                host_feed: &host_feed_c,
                                host_runs: &host_runs_c,
                                progress: &progress_c,
                                daemon_chats: &daemon_chats_c,
                                bots: &bots_c,
                                stderr: &stderr_c,
                            },
                            &device_id,
                            BotNoticeRevokePolicy::WhenAvailable,
                        )
                        .await
                    })
                })
            },
        });
        let mcp_warn = Arc::clone(&stderr);
        let mcp = Arc::new(AidenMcpHost::new(AidenMcpHostOptions {
            state: mcp_state,
            tools: tool_runner,
            supported: cfg!(unix),
            default_port: mcp_port.unwrap_or(CLI_MCP_DEFAULT_PORT),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            log: Some(Arc::new(move |event: &str, problem: Option<&str>| {
                if event == "start-failed" {
                    let suffix = problem.map_or_else(String::new, |p| format!(" ({p})"));
                    mcp_warn(&format!("aiden: The MCP server could not start{suffix}.\n"));
                }
            })),
            analytics: Some(analytics_for_mcp),
        }));

        Ok(Self {
            agent_dir: agent_dir.to_path_buf(),
            service,
            state,
            tailscale,
            roots,
            owners,
            remote_chats,
            streams,
            runs: remote_run_journal,
            turn_runner,
            host_feed,
            host_runs,
            progress,
            daemon_chats,
            bots,
            mcp,
            stderr,
            _triage_wake: Mutex::new(Some(triage_wake)),
            _chat_index_sub: Mutex::new(Some(chat_index_sub)),
            _run_change_detach: Mutex::new(Some(run_change_detach)),
        })
    }

    /// Starts a live [`CliRemote`] HTTPS listener bound to an ephemeral port with Bonjour and
    /// Tailscale disabled (used by integration tests to exercise the real Remote router and TLS
    /// stack directly).
    pub async fn start_standalone(
        agent_dir: &Path,
        daemon_chats: Arc<DaemonChats>,
        env: &EnvSnapshot,
    ) -> Result<Self, String> {
        Self::start_with_bots(agent_dir, daemon_chats, None, env).await
    }

    /// Starts a live [`CliRemote`] bound to an existing `daemon_chats` and optional `bots` instance.
    pub async fn start_with_bots(
        agent_dir: &Path,
        daemon_chats: Arc<DaemonChats>,
        bots_override: Option<Arc<CliBots>>,
        env: &EnvSnapshot,
    ) -> Result<Self, String> {
        let stderr: OutputSink = Arc::new(|_| {});
        let scheduler = CliScheduler::new(agent_dir.to_path_buf(), Arc::clone(&stderr), env.clone());
        let cancel_gen: WorkspaceCancelFn = {
            let chats_c = Arc::clone(&daemon_chats);
            Arc::new(move |ws_id: String| {
                let chats_c = Arc::clone(&chats_c);
                Box::pin(async move {
                    if let Ok(list) = chats_c.chat_store.list(Some(&ws_id)) {
                        let chat_ids: Vec<String> = list
                            .iter()
                            .filter_map(|c| c.get("id").and_then(aiden_json::Value::as_str).map(str::to_owned))
                            .collect();
                        for cid in &chat_ids {
                            chats_c.cancel_chat(cid, "workspace_access_revoked").await;
                        }
                        for cid in &chat_ids {
                            let _ = chats_c.wait_for_chat_idle(cid).await;
                        }
                    }
                })
            })
        };
        let cancel_sched: WorkspaceCancelFn = {
            let sched_c = Arc::clone(&scheduler);
            Arc::new(move |ws_id: String| {
                let sched_c = Arc::clone(&sched_c);
                Box::pin(async move {
                    drop(sched_c.service.cancel_workspace(&ws_id).await);
                })
            })
        };
        let resume_sched: WorkspaceCancelFn = {
            let sched_c = Arc::clone(&scheduler);
            Arc::new(move |ws_id: String| {
                let sched_c = Arc::clone(&sched_c);
                Box::pin(async move {
                    drop(sched_c.service.resume_workspace(&ws_id).await);
                })
            })
        };
        let workspaces =
            Arc::new(CliWorkspaceRuntime::new(agent_dir.to_path_buf(), cancel_gen, cancel_sched, resume_sched, None));
        let bots = match bots_override {
            Some(b) => b,
            None => Arc::new(CliBots::create(agent_dir, Arc::clone(&daemon_chats), env)?),
        };
        bots.ensure_init().await?;
        daemon_chats.set_bots(bots.daemon_bot_runtime());
        let notice_poster: Arc<dyn aiden_subagents::background_runtime::NoticePoster> = Arc::new(CliChatNoticePoster {
            chat_store: Arc::clone(&daemon_chats.chat_store),
            deletion: Arc::clone(&daemon_chats.deletion),
            ids: Arc::new(RandomIds),
            clock: Arc::new(SystemClock::new()),
        });
        let bg = Arc::new(CliBackgroundSubagents::new(
            agent_dir.to_path_buf(),
            CliBackgroundSubagentsOptions { notice_poster: Some(notice_poster), ..Default::default() },
        )?);
        let progress_events = Arc::new(ChatProgressEvents::new());
        let mut candidate_ports = Vec::with_capacity(4);
        let mut held_listeners = Vec::with_capacity(4);
        for _ in 0..32 {
            if candidate_ports.len() >= 4 {
                break;
            }
            if let Ok(sock) = std::net::TcpListener::bind(("127.0.0.1", 0))
                && let Ok(addr) = sock.local_addr()
            {
                let p = u32::from(addr.port());
                if (1024..65_534).contains(&p) && p.is_multiple_of(2) {
                    candidate_ports.push(p);
                    held_listeners.push(sock);
                }
            }
        }
        drop(held_listeners);
        let remote = Self::create(
            agent_dir,
            CliRemoteDeps {
                workspaces,
                daemon_chats,
                scheduler,
                bots,
                background_subagents: bg,
                progress_events,
                tailscale_override: Some(Arc::new(aiden_remote_server::access::NoTailscale)),
                bonjour_override: Some(Arc::new(NoopBonjour)),
                port_candidates: Some(candidate_ports),
                bind_mode: Some(BindMode::Loopback),
                mcp_port: Some(0),
                state_deps: None,
                stderr,
            },
            env,
        )
        .await?;
        remote.start().await?;
        Ok(remote)
    }

    /// Bound HTTPS LAN port.
    pub async fn port(&self) -> u16 {
        self.service.status().await.ok().map_or(0, |s| s.lan_port) as u16
    }

    /// Path to the generated Remote CA certificate PEM.
    pub fn ca_cert_path(&self) -> PathBuf {
        self.agent_dir.join("remote-tls").join("ca-certificate.pem")
    }

    /// Reads the generated Remote CA certificate PEM text.
    pub fn ca_cert_pem(&self) -> Result<String, String> {
        fs::read_to_string(self.ca_cert_path()).map_err(|e| e.to_string())
    }

    /// Revokes a paired device and disconnects all its active Remote/feed/run/Bot streams.
    pub async fn revoke_device(&self, device_id: &str) -> Result<bool, String> {
        revoke_device_runtime(
            RevokeDeviceDeps {
                state: &self.state,
                streams: &self.streams,
                remote_chats: &self.remote_chats,
                owners: &self.owners,
                host_feed: &self.host_feed,
                host_runs: &self.host_runs,
                progress: &self.progress,
                daemon_chats: &self.daemon_chats,
                bots: &self.bots,
                stderr: &self.stderr,
            },
            device_id,
            BotNoticeRevokePolicy::Required,
        )
        .await
    }

    /// Runs an `apps` command with an explicit TTY flag (matching CLI stderr warning behavior).
    pub async fn apps_with_tty(&self, args: &[&str], stdout_is_tty: bool) -> Result<CliAppsCommandOutput, String> {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let json = self.apps_command(&owned).await?;
        let stderr = if !stdout_is_tty && args.first().copied() == Some("connect") {
            format!("{CLI_APPS_TOKEN_STDERR_WARNING}\n")
        } else {
            String::new()
        };
        Ok(CliAppsCommandOutput { json, stderr })
    }

    /// Issues a paired device credential directly in [`StateRegistry`].
    pub async fn issue_device(
        &self,
        name: &str,
        capabilities: Option<Vec<Capability>>,
        accepts_bot_capabilities: bool,
        accepts_progress_capabilities: bool,
    ) -> Result<(String, String), String> {
        let issued = self
            .state
            .issue_device(IssueDeviceInput {
                name: name.to_owned(),
                device_type: Some(DeviceType::Iphone),
                client_version: "test".to_owned(),
                capabilities,
                accepts_bot_capabilities,
                accepts_progress_capabilities,
                authorize_commit: None,
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok((issued.device.id, issued.credential))
    }

    async fn start(&self) -> Result<(), String> {
        self.service.initialize().await.map_err(|e| e.to_string())?;
        self.service.set_enabled(true).await.map_err(|e| e.to_string())?;
        let status = self.service.status().await.map_err(|e| e.to_string())?;
        if !status.running {
            return Err(status.error.unwrap_or_else(|| "Remote listeners could not start.".to_owned()));
        }
        // Off until an app is connected; non-fatal if port busy.
        let _ = self.mcp.initialize().await;
        Ok(())
    }

    /// Stops MCP and Remote HTTPS listeners and settles in-flight work.
    pub async fn stop(&self) {
        // Close MCP listener first so no outside app starts a turn while the rest stops.
        self.mcp.stop().await;
        self.service.stop_and_settle().await;
    }

    async fn status(&self) -> Result<AccessStatus, String> {
        self.service.status().await.map_err(|e| e.to_string())
    }

    async fn apps_command(&self, args: &[String]) -> Result<Value, String> {
        let action = args.first().map_or("list", String::as_str);
        let rest = if args.len() > 1 { &args[1..] } else { &[] };
        match action {
            "list" => {
                if !rest.is_empty() {
                    return Err(CLI_APPS_USAGE.to_owned());
                }
                let server = self.mcp.status().await;
                let apps = self.mcp.list_apps().await?;
                Ok(json!({ "server": server, "apps": apps }))
            }
            "connect" => {
                let (name, access) = parse_apps_connect_args(rest)?;
                self.mcp.set_enabled(true).await?;
                let issued = self.mcp.issue_app(&name, access).await?;
                let server = self.mcp.status().await;
                Ok(json!({ "app": issued.app, "token": issued.credential, "server": server }))
            }
            "revoke" => {
                if rest.len() != 1 || rest[0].is_empty() {
                    return Err("Usage: apps revoke <app-id> (see `aiden apps list`)".to_owned());
                }
                let revoked = self.mcp.revoke_app(&rest[0]).await?;
                if !revoked {
                    return Err("No connected app has that id. See `aiden apps list`.".to_owned());
                }
                Ok(json!({ "revoked": revoked }))
            }
            "on" | "off" => {
                if !rest.is_empty() {
                    return Err(CLI_APPS_USAGE.to_owned());
                }
                let status = self.mcp.set_enabled(action == "on").await?;
                serde_json::to_value(status).map_err(|e| e.to_string())
            }
            _ => Err(CLI_APPS_USAGE.to_owned()),
        }
    }

    /// Executes a `remote <subcommand>` control operation.
    pub async fn command(&self, args: &[String]) -> Result<Value, String> {
        let action = args.first().map_or("status", String::as_str);
        let value = args.get(1).map(String::as_str);
        match action {
            "status" => {
                let st = self.status().await?;
                Ok(aiden_json_to_serde(&st.to_value()))
            }
            "devices" => {
                let doc = self.state.snapshot().await.map_err(|e| e.to_string())?;
                Ok(aiden_json_to_serde(&doc.to_value()).get("devices").cloned().unwrap_or_else(|| json!([])))
            }
            "revoke" => {
                let Some(id) = value.filter(|s| !s.is_empty()) else {
                    return Err("Provide a paired device id.".to_owned());
                };
                let revoked = revoke_device_runtime(
                    RevokeDeviceDeps {
                        state: &self.state,
                        streams: &self.streams,
                        remote_chats: &self.remote_chats,
                        owners: &self.owners,
                        host_feed: &self.host_feed,
                        host_runs: &self.host_runs,
                        progress: &self.progress,
                        daemon_chats: &self.daemon_chats,
                        bots: &self.bots,
                        stderr: &self.stderr,
                    },
                    id,
                    BotNoticeRevokePolicy::Required,
                )
                .await?;
                Ok(json!({ "revoked": revoked }))
            }
            "pair" => match value {
                Some("lan") => {
                    let opened = self.service.begin_pairing(PairingTransport::Lan).await.map_err(|e| e.to_string())?;
                    Ok(json!({
                        "sessionId": opened.pairing.session_id,
                        "manualCode": opened.pairing.manual_code,
                        "bootstrap": aiden_json_to_serde(&opened.pairing.bootstrap),
                        "qrPayload": opened.qr_payload,
                    }))
                }
                Some("tailscale") => {
                    let svc = RemoteServiceTailscaleAdapter { service: Arc::clone(&self.service) };
                    let ts = TailscalePortNodeAdapter { port: Arc::clone(&self.tailscale) };
                    begin_tailscale_pairing(&svc, &ts).await
                }
                _ => Err("Usage: remote pair lan|tailscale".to_owned()),
            },
            "pair-status" => Ok(cli_pairing_status(self.service.pairing_status())),
            "pair-cancel" => {
                let Some(id) = value.filter(|s| !s.is_empty()) else {
                    return Err("Provide a pairing session id.".to_owned());
                };
                let closed = self.service.close_pairing(id).await;
                Ok(json!({ "closed": closed }))
            }
            "roots" => {
                let doc = self.state.snapshot().await.map_err(|e| e.to_string())?;
                let list: Vec<Value> = doc
                    .approved_roots
                    .iter()
                    .filter_map(|root| {
                        let id = root.get("id").and_then(aiden_json::Value::as_str)?;
                        let label = root.get("label").and_then(aiden_json::Value::as_str).unwrap_or(id);
                        Some(json!({ "id": id, "label": label }))
                    })
                    .collect();
                Ok(Value::Array(list))
            }
            "approve-root" => {
                let Some(folder) = value.filter(|s| !s.is_empty()) else {
                    return Err("Usage: remote approve-root <path> [--entire-home]".to_owned());
                };
                let confirm_home = args.get(2).map(String::as_str) == Some("--entire-home");
                let root = self
                    .roots
                    .add_local_folder(
                        folder,
                        AddFolderOptions { confirm_home_directory: confirm_home, ..AddFolderOptions::default() },
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "id": root.id, "label": root.label, "folderPath": root.folder_path }))
            }
            "remove-root" => {
                let Some(root_id) = value.filter(|s| !s.is_empty()) else {
                    return Err("Usage: remote remove-root <id>".to_owned());
                };
                let removed = self.roots.remove_local_root(root_id, None).await.map_err(|e| e.to_string())?;
                Ok(json!(removed))
            }
            "network" => match value {
                Some("local") => {
                    self.service
                        .set_connection_mode(ConnectionMode::Lan)
                        .await
                        .map_err(|e| with_tailscale_setup_message(&e.to_string()))?;
                    let st = self.status().await?;
                    Ok(aiden_json_to_serde(&st.to_value()))
                }
                Some(net @ ("tailscale" | "both")) => {
                    let svc = RemoteServiceTailscaleAdapter { service: Arc::clone(&self.service) };
                    let ts = TailscalePortNodeAdapter { port: Arc::clone(&self.tailscale) };
                    connect_tailscale_transport(&svc, &ts, Some(net)).await?;
                    let st = self.status().await?;
                    Ok(aiden_json_to_serde(&st.to_value()))
                }
                _ => Err("Usage: remote network local|tailscale|both".to_owned()),
            },
            "mode" => {
                let Some(mode) = value.and_then(ConnectionMode::parse) else {
                    return Err("Usage: remote mode lan|tailscale|both".to_owned());
                };
                self.service.set_connection_mode(mode).await.map_err(|e| e.to_string())?;
                let st = self.status().await?;
                Ok(aiden_json_to_serde(&st.to_value()))
            }
            "tailscale-prepare" => {
                let svc = RemoteServiceTailscaleAdapter { service: Arc::clone(&self.service) };
                let ts = TailscalePortNodeAdapter { port: Arc::clone(&self.tailscale) };
                connect_tailscale_transport(&svc, &ts, None).await?;
                let st = self.status().await?;
                Ok(aiden_json_to_serde(&st.to_value()))
            }
            "tailscale-connect" => {
                self.service.connect_tailscale().await.map_err(|e| e.to_string())?;
                let st = self.status().await?;
                Ok(aiden_json_to_serde(&st.to_value()))
            }
            "tailscale-disconnect" => {
                self.service.disconnect_tailscale().await.map_err(|e| e.to_string())?;
                let st = self.status().await?;
                Ok(aiden_json_to_serde(&st.to_value()))
            }
            "tailscale-review" => {
                let review = self.service.review_tailscale_takeover().await.map_err(|e| e.to_string())?;
                Ok(json!({ "token": review.token, "expiresAt": review.expires_at }))
            }
            "tailscale-takeover" => {
                let Some(token) = value.filter(|s| !s.is_empty()) else {
                    return Err("Provide a takeover token from `aiden remote tailscale-review`.".to_owned());
                };
                self.service.take_over_tailscale(token).await.map_err(|e| e.to_string())?;
                let st = self.status().await?;
                Ok(aiden_json_to_serde(&st.to_value()))
            }
            "tailscale-reconcile" => {
                self.service.reconcile_tailscale().await.map_err(|e| e.to_string())?;
                let st = self.status().await?;
                Ok(aiden_json_to_serde(&st.to_value()))
            }
            _ => Err("Usage: remote status|devices|revoke <id>|pair lan|tailscale|pair-status|pair-cancel <session-id>|roots|approve-root <path>|remove-root <id>|network local|tailscale|both|mode lan|tailscale|both|tailscale-connect|tailscale-prepare|tailscale-disconnect|tailscale-review|tailscale-takeover <token>|tailscale-reconcile".to_owned()),
        }
    }
}

fn scope_label(scope: &HookScope) -> String {
    match scope {
        HookScope::Global => "global".to_owned(),
        HookScope::Workspace { workspace_root } => format!("workspace:{workspace_root}"),
        HookScope::Chat { chat_id } => format!("chat:{chat_id}"),
        HookScope::Bot { bot_id } => format!("bot:{bot_id}"),
    }
}

fn hook_status_str(status: HookStatus) -> &'static str {
    match status {
        HookStatus::Active => "active",
        HookStatus::WaitingForApproval => "waiting-for-approval",
        HookStatus::Changed => "changed",
        HookStatus::Disabled => "disabled",
        HookStatus::DisabledAfterFailures => "disabled-after-failures",
        HookStatus::Unsupported => "unsupported",
        HookStatus::Missing => "missing",
    }
}

fn hook_row(hook: &HookListing) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_owned(), json!(hook.id));
    obj.insert("name".to_owned(), json!(hook.name));
    obj.insert("event".to_owned(), json!(hook.configured_event));
    obj.insert("matcher".to_owned(), json!(hook.matcher));
    obj.insert("scope".to_owned(), json!(scope_label(&hook.scope)));
    obj.insert("source".to_owned(), serde_json::to_value(hook.source).unwrap_or(Value::Null));
    obj.insert("status".to_owned(), json!(hook_status_str(hook.status)));
    obj.insert("command".to_owned(), json!(hook.handler.command));
    obj.insert("digest".to_owned(), json!(hook.digest));
    if let Some(timeout) = hook.handler.timeout {
        if timeout.fract() == 0.0 && timeout >= 0.0 {
            obj.insert("timeout".to_owned(), json!(timeout as u64));
        } else {
            obj.insert("timeout".to_owned(), json!(timeout));
        }
    }
    if hook.handler.fail_closed == Some(true) {
        obj.insert("failClosed".to_owned(), json!(true));
    }
    if hook.handler.runs_async == Some(true) {
        obj.insert("async".to_owned(), json!(true));
    }
    if let Some(ref env_allow) = hook.handler.env_allow
        && !env_allow.is_empty()
    {
        obj.insert("envAllow".to_owned(), json!(env_allow));
    }
    if let Some(ref script_files) = hook.script_files
        && !script_files.is_empty()
    {
        obj.insert("scriptFiles".to_owned(), json!(script_files));
    }
    if let Some(coverage) = hook.script_coverage {
        obj.insert("scriptCoverage".to_owned(), serde_json::to_value(coverage).unwrap_or(Value::Null));
    }
    if let Some(ref reason) = hook.unsupported_reason {
        obj.insert("unsupportedReason".to_owned(), json!(reason));
    }
    if let Some(ref run) = hook.last_run {
        obj.insert(
            "lastRun".to_owned(),
            json!({
                "at": format_rfc3339_ms(run.started_at),
                "result": run.result,
                "exitCode": run.exit_code,
                "timedOut": run.timed_out,
                "durationMs": run.duration_ms,
            }),
        );
    }
    Value::Object(obj)
}

async fn every_hook(agent_dir: &Path, service: &HookService) -> Result<aiden_hooks::HookList, String> {
    let workspaces = load_workspaces(agent_dir)?;
    let mut scopes = vec![HookScope::Global];
    for ws in workspaces {
        if !ws.folder_path.is_empty() {
            scopes.push(HookScope::Workspace { workspace_root: ws.folder_path });
        }
    }
    let registered = service.list_hooks(Some(&scopes)).await?;
    let known = service.list_hooks(None).await?;
    let mut by_id: HashMap<String, HookListing> = HashMap::new();
    let mut hooks = Vec::new();
    for hook in registered.hooks.into_iter().chain(known.hooks) {
        if by_id.insert(hook.id.clone(), hook.clone()).is_none() {
            hooks.push(hook);
        }
    }
    let mut files_by_root = HashMap::new();
    for file in registered.workspace_files.into_iter().chain(known.workspace_files) {
        files_by_root.insert(file.workspace_root.clone(), file);
    }
    Ok(aiden_hooks::HookList {
        hooks,
        paused: known.paused,
        disabled_by_environment: known.disabled_by_environment,
        workspace_files: files_by_root.into_values().collect(),
    })
}

pub async fn start_cli_hooks(agent_dir: &Path, env: &EnvSnapshot, stderr: &OutputSink) -> Option<Arc<HookService>> {
    let hooks_root = agent_dir.join("hooks");
    // Protect the hook store from agent file tools first, whether or not hooks run on this OS.
    aiden_tools::coding::add_protected_agent_config_roots(std::slice::from_ref(&hooks_root));
    if !cfg!(unix) {
        return None;
    }
    let home_dir = aiden_profile::home_dir(env).unwrap_or_else(|| agent_dir.to_path_buf());
    let svc = Arc::new(HookService::new(HookServiceDeps::new(hooks_root, home_dir)));
    if let Err(err) = svc.load().await {
        stderr(&format!("aiden: The hook store could not be read, so tool calls are blocked until it loads: {err}\n"));
    }
    Some(svc)
}

pub async fn stop_cli_hooks(service: Option<&Arc<HookService>>) {
    let Some(hooks) = service else {
        return;
    };
    hooks.dispatcher().stop_background_hooks();
    drop(timeout(HOOK_BACKGROUND_STOP_TIMEOUT, hooks.dispatcher().when_background_idle()).await);
    hooks.flush().await;
}

pub async fn hooks_command(agent_dir: &Path, service: &HookService, args: &[String]) -> Result<Value, String> {
    let action = args.first().map_or("list", String::as_str);
    let rest = if args.len() > 1 { &args[1..] } else { &[] };
    match action {
        "list" => {
            if !rest.is_empty() {
                return Err(HOOKS_USAGE.to_owned());
            }
            let listed = every_hook(agent_dir, service).await?;
            let rows: Vec<Value> = listed.hooks.iter().map(hook_row).collect();
            let ws_files: Vec<Value> = listed
                .workspace_files
                .iter()
                .filter(|f| f.present)
                .map(|f| json!({ "workspaceRoot": f.workspace_root, "problems": f.problems, "warnings": f.warnings }))
                .collect();
            let mut obj = Map::new();
            obj.insert("paused".to_owned(), json!(listed.paused));
            obj.insert("disabledByEnvironment".to_owned(), json!(listed.disabled_by_environment));
            if !cfg!(unix) {
                obj.insert("unavailable".to_owned(), json!("Hooks run only on macOS and Linux."));
            }
            obj.insert("hooks".to_owned(), Value::Array(rows));
            obj.insert("workspaceFiles".to_owned(), Value::Array(ws_files));
            Ok(Value::Object(obj))
        }
        "approve" => {
            if rest.len() != 2 {
                return Err(HOOKS_USAGE.to_owned());
            }
            let (id, digest) = (rest[0].as_str(), rest[1].as_str());
            let valid_digest = digest.len() == 64 && digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            if !valid_digest {
                return Err(format!("{digest} is not a hook digest. Copy it from `aiden hooks list`."));
            }
            let _ = every_hook(agent_dir, service).await?;
            match service.approve_digest(id, digest).await {
                Ok(approved) => Ok(hook_row(&approved)),
                Err(reason) => Err(reason),
            }
        }
        "disable" | "enable" => {
            if rest.len() != 1 || rest[0].is_empty() {
                return Err(HOOKS_USAGE.to_owned());
            }
            let id = rest[0].as_str();
            let listed = every_hook(agent_dir, service).await?;
            if !listed.hooks.iter().any(|h| h.id == id) {
                return Err(format!("There is no hook with the id {id}."));
            }
            let updated = service.set_enabled(id, action == "enable").await?;
            if !updated {
                return Err(format!("There is no hook with the id {id}."));
            }
            let refreshed = every_hook(agent_dir, service).await?;
            if let Some(hook) = refreshed.hooks.iter().find(|h| h.id == id) {
                Ok(hook_row(hook))
            } else {
                Ok(json!({ "id": id, "enabled": action == "enable" }))
            }
        }
        "pause" | "resume" => {
            if !rest.is_empty() {
                return Err(HOOKS_USAGE.to_owned());
            }
            let paused = action == "pause";
            service.set_paused(paused).await?;
            Ok(json!({ "paused": paused }))
        }
        "test" => {
            if rest.len() != 2 {
                return Err(HOOKS_USAGE.to_owned());
            }
            let (id, digest) = (rest[0].as_str(), rest[1].as_str());
            let valid_digest = digest.len() == 64 && digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            if !valid_digest {
                return Err(format!("{digest} is not a hook digest. Copy it from `aiden hooks list`."));
            }
            if !cfg!(unix) {
                return Err("Hooks run only on macOS and Linux.".to_owned());
            }
            let _ = every_hook(agent_dir, service).await?;
            let tested = service
                .test_hook(HookTestTarget::Saved { hook_id: id.to_owned(), digest: digest.to_owned() }, None)
                .await?;
            let mut obj = Map::new();
            obj.insert("hookId".to_owned(), json!(id));
            obj.insert("matched".to_owned(), json!(tested.matched));
            obj.insert("exitCode".to_owned(), json!(tested.exit_code));
            obj.insert("timedOut".to_owned(), json!(tested.timed_out));
            obj.insert("durationMs".to_owned(), json!(tested.duration_ms));
            if let Some(decision) = tested.outcome.decision {
                obj.insert("decision".to_owned(), serde_json::to_value(decision).unwrap_or(Value::Null));
            }
            if let Some(ref reason) = tested.outcome.reason {
                obj.insert("reason".to_owned(), json!(reason));
            }
            let stdout: String = tested.stdout.chars().take(HOOK_TEST_OUTPUT_CHARS).collect();
            let stderr: String = tested.stderr.chars().take(HOOK_TEST_OUTPUT_CHARS).collect();
            obj.insert("stdout".to_owned(), json!(stdout));
            obj.insert("stderr".to_owned(), json!(stderr));
            Ok(Value::Object(obj))
        }
        _ => Err(HOOKS_USAGE.to_owned()),
    }
}

/// Admin entry point for `aiden hooks …` (`hooksAdminCommand` in `packages/cli/src/hooks.ts`).
///
/// Routes through the running daemon when reachable, otherwise acquires the `serve` lease and
/// opens the hook store directly.
pub async fn hooks_admin_command(
    agent_dir: &Path,
    args: &[String],
    is_interactive: bool,
    env: &EnvSnapshot,
) -> Result<Value, String> {
    let action = args.first().map_or("list", String::as_str);
    if matches!(action, "approve" | "enable" | "resume" | "test") && !is_interactive {
        return Err(format!(
            "aiden hooks {action} must be run by a person at a terminal: stdin and stdout must both be a TTY."
        ));
    }
    match remote_daemon_command(agent_dir, "hooks", args, env).await {
        Ok(val) => return Ok(val),
        Err(err) if matches!(err.code.as_deref(), Some("ENOENT" | "ECONNREFUSED")) => {}
        Err(err) => return Err(err.message),
    }
    let mut lease = acquire_lease(&agent_dir.join("serve"), false, None)?;
    let home_dir = aiden_profile::home_dir(env).unwrap_or_else(|| agent_dir.to_path_buf());
    let service = HookService::new(HookServiceDeps::new(agent_dir.join("hooks"), home_dir));
    let result = async {
        service.load().await?;
        let res = hooks_command(agent_dir, &service, args).await;
        service.flush().await;
        res
    }
    .await;
    lease.release();
    result
}

/// Optional async hook invoked before a `workspace access` mutation runs (used by integration
/// tests to exercise drain-then-settle shutdown while a control command is in flight).
#[doc(hidden)]
pub type WorkspaceMutationHook = Arc<dyn Fn(String) -> BoxFut<'static, ()> + Send + Sync>;

/// Optional callback invoked right before binding `serve.sock` (used by integration tests to
/// exercise cancellation mid-startup).
#[doc(hidden)]
pub type StartupStageHook = Arc<dyn Fn() + Send + Sync>;

/// Internal test-only lifecycle hooks kept off the public production options surface.
#[doc(hidden)]
#[derive(Default)]
pub struct ServeTestHooks {
    pub owner_argv: Option<Vec<String>>,
    pub before_socket_bind: Option<StartupStageHook>,
    pub before_workspace_mutation: Option<WorkspaceMutationHook>,
}

/// Live handles for a running [`start_serve`] instance (used by in-process integration tests to
/// exercise the exact unified `serve_owned` daemon without a shadow host).
pub struct ServeHandles {
    /// Live daemon chat orchestrator and chat store.
    pub chats: Arc<DaemonChats>,
    /// Live CLI scheduler.
    pub scheduler: Arc<CliScheduler>,
    /// Live CLI Bots service.
    pub bots: Arc<CliBots>,
    /// Live background subagent orchestrator.
    pub background_subagents: Arc<CliBackgroundSubagents>,
    /// Live Remote + Inbox + MCP Apps surface (when `options.remote` is `true`).
    pub remote: Option<Arc<CliRemote>>,
}

/// Running handle returned by [`start_serve`]. Call [`RunningServe::stop`] for ordered
/// drain-then-settle teardown.
pub struct RunningServe {
    /// Live daemon chat orchestrator and chat store.
    pub chats: Arc<DaemonChats>,
    /// Live CLI scheduler.
    pub scheduler: Arc<CliScheduler>,
    /// Live CLI Bots service.
    pub bots: Arc<CliBots>,
    /// Live background subagent orchestrator.
    pub background_subagents: Arc<CliBackgroundSubagents>,
    /// Live Remote + Inbox + MCP Apps surface (when `options.remote` is `true`).
    pub remote: Option<Arc<CliRemote>>,
    shutdown: CancellationToken,
    done: tokio::task::JoinHandle<Result<(), String>>,
}

impl RunningServe {
    /// Triggers ordered drain-then-settle shutdown and waits for teardown to complete.
    pub async fn stop(self) {
        self.shutdown.cancel();
        drop(self.done.await);
    }
}

/// Options for [`serve`] and [`start_serve`].
pub struct ServeOptions {
    /// Start the Remote HTTPS listener and controls (default `true`).
    pub remote: bool,
    /// Called once all startup stages succeed and the server enters [`ServePhase::Serving`].
    pub on_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Stderr sink for startup/shutdown status lines.
    pub stderr: OutputSink,
    /// Optional custom Tailscale controller (defaults to real [`TailscaleController`]).
    pub tailscale: Option<Arc<dyn TailscalePort>>,
    /// Optional custom Bonjour publisher (defaults to real [`CliBonjourPublisher`]).
    pub bonjour: Option<Arc<dyn BonjourPublisher>>,
    /// Optional candidate ports for Remote (defaults to `49320..` CLI range).
    pub port_candidates: Option<Vec<u32>>,
    /// Optional bind mode override for Remote (defaults to [`BindMode::Wildcard`]).
    pub bind_mode: Option<BindMode>,
    /// Optional default port override for loopback `/mcp` (defaults to `49322`).
    pub mcp_port: Option<u16>,
    /// Optional [`StateDependencies`] override (e.g. fast digest for tests).
    pub state_deps: Option<Arc<dyn StateDependencies>>,
    /// When `true`, starts server analytics inside `serve_owned` and flushes it on teardown.
    pub start_analytics: bool,
    #[doc(hidden)]
    pub test_hooks: ServeTestHooks,
}

impl ServeOptions {
    /// Attaches test-only hooks (hidden from production documentation).
    #[doc(hidden)]
    pub fn with_test_hooks(mut self, hooks: ServeTestHooks) -> Self {
        self.test_hooks = hooks;
        self
    }
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            remote: true,
            on_ready: None,
            stderr: Arc::new(|text| {
                eprint!("{text}");
            }),
            tailscale: None,
            bonjour: None,
            port_candidates: None,
            bind_mode: None,
            mcp_port: None,
            state_deps: None,
            start_analytics: false,
            test_hooks: ServeTestHooks::default(),
        }
    }
}

/// Starts the unified [`serve`] daemon in a background task and returns its live [`RunningServe`]
/// handles once all startup stages are ready.
pub async fn start_serve(agent_dir: &Path, options: ServeOptions, env: &EnvSnapshot) -> Result<RunningServe, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let shutdown = CancellationToken::new();
    let shutdown_bg = shutdown.clone();
    let dir = agent_dir.to_path_buf();
    let env_bg = env.clone();
    let done = tokio::spawn(async move { serve_with_handles(&dir, shutdown_bg, options, &env_bg, Some(tx)).await });
    match rx.await {
        Ok(handles) => Ok(RunningServe {
            chats: handles.chats,
            scheduler: handles.scheduler,
            bots: handles.bots,
            background_subagents: handles.background_subagents,
            remote: handles.remote,
            shutdown,
            done,
        }),
        Err(_) => {
            let err = match done.await {
                Ok(Err(e)) => e,
                Ok(Ok(())) => "Server exited before becoming ready.".to_owned(),
                Err(e) => format!("Server task panicked: {e}"),
            };
            Err(err)
        }
    }
}

struct ControlContext {
    agent_dir: PathBuf,
    lifetime: ServeLifetime,
    hooks: Option<Arc<HookService>>,
    workspaces: Arc<CliWorkspaceRuntime>,
    scheduler: Arc<CliScheduler>,
    bots: Arc<CliBots>,
    remote: Option<Arc<CliRemote>>,
}

async fn serve_status_reply(remote: Option<&CliRemote>, args: &[String]) -> Result<Value, String> {
    if args.len() != 1 || args[0] != "status" {
        return Err("Usage: serve status".to_owned());
    }
    let Some(remote) = remote else {
        return Ok(json!({ "remote": { "on": false } }));
    };
    let st = remote.status().await?;
    let mut obj = Map::new();
    obj.insert("on".to_owned(), json!(st.running));
    obj.insert("connectionMode".to_owned(), json!(st.connection_mode.as_str()));
    obj.insert("lanPort".to_owned(), json!(st.lan_port));
    if let Some(ep) = st.lan_endpoint {
        obj.insert("lanEndpoint".to_owned(), json!(ep));
    }
    if let Some(ep) = st.tailscale_endpoint {
        obj.insert("tailscaleEndpoint".to_owned(), json!(ep));
    }
    obj.insert("tailscaleConnected".to_owned(), json!(st.tailscale_connected));
    obj.insert("pairedDeviceCount".to_owned(), json!(st.paired_device_count));
    if let Some(err) = st.error {
        obj.insert("error".to_owned(), json!(err));
    }
    Ok(json!({ "remote": Value::Object(obj) }))
}

async fn dispatch_control_frame(ctx: &ControlContext, raw: &[u8]) -> Result<Value, String> {
    if !ctx.lifetime.accepts_commands() {
        return Err("The Aiden daemon is shutting down.".to_owned());
    }
    let text = std::str::from_utf8(raw).map_err(|e| format!("Invalid UTF-8: {e}"))?;
    let request: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let Some(command) = request.get("command").and_then(Value::as_str) else {
        return Err("Invalid daemon command.".to_owned());
    };
    if !ALLOWED_DAEMON_COMMANDS.contains(&command) {
        return Err("Invalid daemon command.".to_owned());
    }
    let Some(raw_args) = request.get("args").and_then(Value::as_array) else {
        return Err("Invalid daemon command.".to_owned());
    };
    let mut args = Vec::with_capacity(raw_args.len());
    for item in raw_args {
        let Some(s) = item.as_str() else {
            return Err("Invalid daemon command.".to_owned());
        };
        args.push(s.to_owned());
    }
    match command {
        "serve" => serve_status_reply(ctx.remote.as_deref(), &args).await,
        "hooks" => {
            let Some(ref hooks) = ctx.hooks else {
                return Err("Hooks are off on this server: they run only on macOS and Linux, and the hook store must be readable.".to_owned());
            };
            hooks_command(&ctx.agent_dir, hooks, &args).await
        }
        "remote" => {
            let Some(ref remote) = ctx.remote else {
                return Err("Remote is off for this server. Restart it with `aiden serve` (without --no-remote) to use Remote controls.".to_owned());
            };
            remote.command(&args).await
        }
        "apps" => {
            let Some(ref remote) = ctx.remote else {
                return Err("Outside apps reach this server through Remote, which is off. Restart it with `aiden serve` (without --no-remote) to connect apps.".to_owned());
            };
            remote.apps_command(&args).await
        }
        "workspace" => ctx.workspaces.command(&args).await,
        "schedule" => ctx.scheduler.command(&args).await,
        "bots" => ctx.bots.command(&args).await,
        _ => Err("Invalid daemon command.".to_owned()),
    }
}

async fn handle_control_client(
    mut stream: UnixStream,
    ctx: Arc<ControlContext>,
    idle_cancel: CancellationToken,
    active_clients: Arc<AtomicUsize>,
) {
    struct ClientCountGuard(Arc<AtomicUsize>);
    impl Drop for ClientCountGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let _count_guard = ClientCountGuard(active_clients);

    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8_192];
    let idle_deadline = Instant::now() + CONTROL_IDLE_TIMEOUT;

    let frame = loop {
        let remaining = idle_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        let read_step = tokio::select! {
            () = idle_cancel.cancelled() => return,
            res = timeout(remaining, stream.read(&mut chunk)) => res,
        };
        let Ok(Ok(n)) = read_step else {
            return;
        };
        if n == 0 {
            return;
        }
        let prev_len = buffer.len();
        buffer.extend_from_slice(&chunk[..n]);
        if let Some(rel_pos) = buffer[prev_len..].iter().position(|&b| b == b'\n') {
            let end = prev_len + rel_pos;
            // The ceiling is on the frame: bytes after its newline are ignored, not counted.
            if end > CONTROL_MAX_REQUEST_BYTES {
                return;
            }
            break buffer[..end].to_vec();
        }
        if buffer.len() > CONTROL_MAX_REQUEST_BYTES {
            return;
        }
    };

    // Once a complete frame is received, track this command in `ServeLifetime` so shutdown
    // waits for execution AND full reply delivery (even to a slow reader).
    // On `CONTROL_COMMAND_TIMEOUT`, close the client socket WITHOUT cancelling the running
    // command (matching TS `daemon-control.ts` socket timeout semantics).
    let cmd_track = ctx.lifetime.track_guard();
    let ctx_for_cmd = Arc::clone(&ctx);
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let _guard = cmd_track;
        let outcome = dispatch_control_frame(&ctx_for_cmd, &frame).await;
        drop(tx.send(outcome));
    });
    let reply_body = match timeout(CONTROL_COMMAND_TIMEOUT, rx).await {
        Ok(Ok(Ok(result))) => json!({ "result": result }),
        Ok(Ok(Err(error))) => json!({ "error": error }),
        Ok(Err(_)) => json!({ "error": "Daemon command failed." }),
        Err(_) => {
            // Timed out waiting on socket: close the socket without cancelling the running command.
            drop(stream.shutdown().await);
            return;
        }
    };
    let _reply_track = ctx.lifetime.track_guard();
    let line = format!(
        "{}\n",
        serde_json::to_string(&reply_body).unwrap_or_else(|_| "{\"error\":\"serialization error\"}".to_owned())
    );
    drop(
        timeout(CONTROL_COMMAND_TIMEOUT, async {
            stream.write_all(line.as_bytes()).await?;
            stream.flush().await?;
            stream.shutdown().await
        })
        .await,
    );
}

fn local_computer_noun() -> &'static str {
    if cfg!(target_os = "macos") { "Mac" } else { "computer" }
}

/// Runs the ordered `aiden serve` lifecycle with lease acquisition, stale-lease recovery,
/// hooks -> scheduler -> chats -> workspace -> Telegram -> Bots -> Remote -> Unix control socket
/// startup, and drain-then-settle teardown (`serve` in `packages/cli/src/serve.ts`).
pub async fn serve(
    agent_dir: &Path,
    shutdown: CancellationToken,
    options: ServeOptions,
    env: &EnvSnapshot,
) -> Result<(), String> {
    serve_with_handles(agent_dir, shutdown, options, env, None).await
}

async fn serve_with_handles(
    agent_dir: &Path,
    shutdown: CancellationToken,
    options: ServeOptions,
    env: &EnvSnapshot,
    on_started: Option<tokio::sync::oneshot::Sender<ServeHandles>>,
) -> Result<(), String> {
    assert_daemon_socket_path_fits(agent_dir)?;
    ensure_private_directory(agent_dir, ExistingDirPolicy::Reject, env)?;
    let _ = recover_stale_serve_lease(agent_dir, env)?;

    let detached = env.get(DETACHED_SERVE_ENV) == Some("1");
    let mut lease = acquire_lease(&agent_dir.join("serve"), detached, options.test_hooks.owner_argv.clone())?;
    let mcp_watch = record_serve_mcp_groups(agent_dir);

    let outcome = serve_owned(agent_dir, shutdown, options, env, on_started).await;

    mcp_watch.stop();
    lease.release();
    outcome
}

async fn serve_owned(
    agent_dir: &Path,
    shutdown: CancellationToken,
    options: ServeOptions,
    env: &EnvSnapshot,
    on_started: Option<tokio::sync::oneshot::Sender<ServeHandles>>,
) -> Result<(), String> {
    let lifetime = ServeLifetime::new();
    if shutdown.is_cancelled() {
        lifetime.begin_drain();
    } else {
        let drain_lifetime = lifetime.clone();
        let drain_signal = shutdown.clone();
        tokio::spawn(async move {
            drain_signal.cancelled().await;
            drain_lifetime.begin_drain();
        });
    }

    // 1. Hooks first, so every surface below sees approved hooks and the hook store is protected.
    let hooks = start_cli_hooks(agent_dir, env, &options.stderr).await;

    // 2. Scheduler -> Chats -> deletion checks & recovery -> Workspace -> Telegram -> Bots.
    let scheduler = CliScheduler::new(agent_dir.to_path_buf(), Arc::clone(&options.stderr), env.clone());
    let chats = DaemonChats::with_env(agent_dir, env.clone());
    if let Some(ref hook_svc) = hooks {
        chats.set_hook_service(Arc::clone(hook_svc));
    }
    // Fail closed before Remote starts if unfinished chat deletion tombstones are corrupt.
    chats.assert_chat_deletions_readable()?;

    // 2a. Background subagents (initialized with real chat-store notice poster & progress events).
    let progress_events = Arc::new(ChatProgressEvents::new());
    let bg_progress_snap = Arc::clone(&progress_events);
    let bg_progress_esc = Arc::clone(&progress_events);
    let notice_poster: Arc<dyn aiden_subagents::background_runtime::NoticePoster> = Arc::new(CliChatNoticePoster {
        chat_store: Arc::clone(&chats.chat_store),
        deletion: Arc::clone(&chats.deletion),
        ids: Arc::new(RandomIds),
        clock: Arc::new(SystemClock::new()),
    });
    let hook_notice_sink = Arc::clone(&options.stderr);
    let home_dir = aiden_profile::home_dir(env).unwrap_or_else(|| agent_dir.to_path_buf());
    let bg_config_dir = env.non_empty("AIDEN_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home_dir.join(".aiden"));
    let bg_env: HashMap<String, String> = env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let background_subagents = Arc::new(CliBackgroundSubagents::new(
        agent_dir.to_path_buf(),
        CliBackgroundSubagentsOptions {
            environment: bg_env,
            config_dir: Some(bg_config_dir),
            now: Some(Arc::new(|| SystemClock::new().now_ms())),
            home_dir: Some(home_dir),
            workspaces: Vec::new(),
            on_snapshot: Some(Arc::new(move |snap: &SubagentRunSnapshotV2| {
                bg_progress_snap.changed(&snap.chat_id);
            })),
            on_escalation_changed: Some(Arc::new(move |chat_id: &str, _| {
                bg_progress_esc.changed(chat_id);
            })),
            notice_poster: Some(notice_poster),
            on_worktree_hook_notice: Some(Arc::new(move |notice: &str| {
                hook_notice_sink(&format!("aiden: hooks: {notice}\n"));
            })),
            ..CliBackgroundSubagentsOptions::default()
        },
    )?);
    struct CliBackgroundSubagentsAdapter(Arc<CliBackgroundSubagents>);
    impl BackgroundSubagentsPort for CliBackgroundSubagentsAdapter {
        fn has_active_runs_for_chat(&self, chat_id: &str) -> bool {
            self.0.has_active_runs_for_chat_sync(chat_id)
        }
        fn quiet_chat(&self, chat_id: &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
            let cid = chat_id.to_owned();
            Box::pin(async move {
                self.0.quiet_chat(&cid).await;
            })
        }
        fn resume_chat(&self, chat_id: &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
            let cid = chat_id.to_owned();
            Box::pin(async move {
                self.0.resume_chat(&cid).await;
            })
        }
        fn cancel_chat(&self, chat_id: &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
            let cid = chat_id.to_owned();
            Box::pin(async move {
                drop(self.0.cancel_chat(&cid).await);
            })
        }
        fn delete_chat(
            &self,
            chat_id: &str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
            let cid = chat_id.to_owned();
            Box::pin(async move { self.0.delete_chat(&cid).await })
        }
    }
    chats.set_background_subagents(Arc::new(CliBackgroundSubagentsAdapter(Arc::clone(&background_subagents))));
    if let Err(err) = chats.recover_chat_deletions().await {
        (options.stderr)(&format!("aiden: Could not finish a chat deletion: {err}\n"));
    }

    let workspaces = {
        let cancel_chats = Arc::clone(&chats);
        let cancel_bg = Arc::clone(&background_subagents);
        let cancel_generation: WorkspaceCancelFn = Arc::new(move |ws_id: String| {
            let cancel_chats = Arc::clone(&cancel_chats);
            let cancel_bg = Arc::clone(&cancel_bg);
            Box::pin(async move {
                drop(cancel_bg.workspace_revoked(&ws_id).await);
                if let Ok(list) = cancel_chats.chat_store.list(Some(&ws_id)) {
                    let chat_ids: Vec<String> = list
                        .iter()
                        .filter_map(|c| c.get("id").and_then(aiden_json::Value::as_str).map(str::to_owned))
                        .collect();
                    for cid in &chat_ids {
                        cancel_chats.cancel_chat(cid, "workspace_access_revoked").await;
                    }
                    for cid in &chat_ids {
                        let _ = cancel_chats.wait_for_chat_idle(cid).await;
                    }
                }
            })
        });
        let cancel_sched = Arc::clone(&scheduler);
        let cancel_schedules: WorkspaceCancelFn = Arc::new(move |ws_id: String| {
            let cancel_sched = Arc::clone(&cancel_sched);
            Box::pin(async move {
                drop(cancel_sched.service.cancel_workspace(&ws_id).await);
            })
        });
        let resume_sched = Arc::clone(&scheduler);
        let resume_schedules: WorkspaceCancelFn = Arc::new(move |ws_id: String| {
            let resume_sched = Arc::clone(&resume_sched);
            Box::pin(async move {
                drop(resume_sched.service.resume_workspace(&ws_id).await);
            })
        });
        Arc::new(CliWorkspaceRuntime::new(
            agent_dir.to_path_buf(),
            cancel_generation,
            cancel_schedules,
            resume_schedules,
            options.test_hooks.before_workspace_mutation.clone(),
        ))
    };

    let telegram =
        CliTelegram::new(agent_dir, (*workspaces).clone(), Arc::clone(&chats), Arc::clone(&options.stderr), env);

    let analytics_run: Option<ServerAnalyticsRun> = if options.start_analytics {
        let launch = resolve_server_launch(env, false);
        let analytics_ctx = default_analytics_context(agent_dir, Arc::clone(&options.stderr), false, env);
        Some(start_server_analytics(launch, &analytics_ctx))
    } else {
        None
    };

    let bots = Arc::new(CliBots::create(agent_dir, Arc::clone(&chats), env)?);
    chats.set_bots(bots.daemon_bot_runtime());
    scheduler.set_bot_routine_executor(bots.bot_routine_executor());

    let mut remote: Option<Arc<CliRemote>> = None;
    let socket_path = daemon_socket(agent_dir);
    let mut socket_bound = false;
    let accept_cancel = CancellationToken::new();
    let idle_cancel = CancellationToken::new();
    let mut accept_handle: Option<tokio::task::JoinHandle<()>> = None;

    let run_result: Result<(), String> = async {
        if shutdown.is_cancelled() {
            return Ok(());
        }

        // 2b. Initialize Bots capability storage & background subagents before Remote accepts requests.
        bots.ensure_init().await?;
        drop(background_subagents.initialize().await);

        // 3. Remote (optional, on by default), with real workspace API, Bots, Tailscale, Bonjour, and MCP Apps.
        if options.remote {
            let cli_remote = CliRemote::create(
                agent_dir,
                CliRemoteDeps {
                    workspaces: Arc::clone(&workspaces),
                    daemon_chats: Arc::clone(&chats),
                    scheduler: Arc::clone(&scheduler),
                    bots: Arc::clone(&bots),
                    background_subagents: Arc::clone(&background_subagents),
                    progress_events: Arc::clone(&progress_events),
                    tailscale_override: options.tailscale.clone(),
                    bonjour_override: options.bonjour.clone(),
                    port_candidates: options.port_candidates.clone(),
                    bind_mode: options.bind_mode,
                    mcp_port: options.mcp_port,
                    state_deps: options.state_deps.clone(),
                    stderr: Arc::clone(&options.stderr),
                },
                env,
            )
            .await
            .map_err(|err| {
                format!(
                    "Remote could not start: {}. Run `aiden serve --no-remote` to serve without Remote.",
                    err.trim_end_matches('.')
                )
            })?;
            cli_remote.start().await.map_err(|err| {
                format!(
                    "Remote could not start: {}. Run `aiden serve --no-remote` to serve without Remote.",
                    err.trim_end_matches('.')
                )
            })?;
            remote = Some(Arc::new(cli_remote));
        }

        if shutdown.is_cancelled() {
            return Ok(());
        }

        // 4. Control socket bind (mode 0600, max 64 clients, 64 KiB frame cap).
        ensure_private_directory(agent_dir, ExistingDirPolicy::Reject, env)?;
        if let Some(ref hook) = options.test_hooks.before_socket_bind {
            hook();
        }
        if shutdown.is_cancelled() {
            return Ok(());
        }
        // Only remove a stale socket file — if a directory occupies the path, bind must fail!
        if let Ok(meta) = fs::symlink_metadata(&socket_path)
            && !meta.is_dir()
        {
            drop(fs::remove_file(&socket_path));
        }
        let listener = UnixListener::bind(&socket_path)
            .map_err(|err| format!("Cannot bind control socket {}: {err}", socket_path.display()))?;
        socket_bound = true;
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))
            .map_err(|err| format!("Cannot chmod control socket {}: {err}", socket_path.display()))?;

        let ctx = Arc::new(ControlContext {
            agent_dir: agent_dir.to_path_buf(),
            lifetime: lifetime.clone(),
            hooks: hooks.clone(),
            workspaces: Arc::clone(&workspaces),
            scheduler: Arc::clone(&scheduler),
            bots: Arc::clone(&bots),
            remote: remote.clone(),
        });
        let active_clients = Arc::new(AtomicUsize::new(0));
        let loop_cancel = accept_cancel.clone();
        let loop_idle = idle_cancel.clone();
        accept_handle = Some(tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    () = loop_cancel.cancelled() => break,
                    res = listener.accept() => res,
                };
                let Ok((stream, _addr)) = accepted else {
                    break;
                };
                if !ctx.lifetime.accepts_commands() {
                    drop(stream);
                    continue;
                }
                let prev = active_clients.fetch_add(1, Ordering::SeqCst);
                if prev >= CONTROL_MAX_CLIENTS {
                    active_clients.fetch_sub(1, Ordering::SeqCst);
                    drop(stream);
                    continue;
                }
                tokio::spawn(handle_control_client(
                    stream,
                    Arc::clone(&ctx),
                    loop_idle.clone(),
                    Arc::clone(&active_clients),
                ));
            }
        }));

        if shutdown.is_cancelled() {
            return Ok(());
        }

        // 5. Start scheduler and Telegram after control socket binds (matching TS serve.ts:121-123).
        scheduler.start().await?;
        if shutdown.is_cancelled() {
            return Ok(());
        }
        telegram.start().await?;
        if shutdown.is_cancelled() {
            return Ok(());
        }

        // 6. Announce readiness on stderr, then mark serving and invoke on_ready.
        (options.stderr)(&format!("Aiden scheduler listening at {}\n", socket_path.display()));
        if let Some(ref cli_remote) = remote {
            let line = match cli_remote.status().await {
                Ok(st) => {
                    let ep = st.lan_endpoint.map_or_else(String::new, |e| format!(" ({e})"));
                    format!(
                        "Aiden Remote listening on port {}{ep}. Pair a device with `aiden remote pair lan|tailscale`.\n",
                        st.lan_port
                    )
                }
                Err(_) => "Aiden Remote listening. Pair a device with `aiden remote pair lan|tailscale`.\n".to_owned(),
            };
            (options.stderr)(&line);
            let mcp_status = cli_remote.mcp.status().await;
            if mcp_status.running
                && let Some(url) = mcp_status.url.as_deref()
            {
                (options.stderr)(&format!(
                    "Aiden MCP server listening at {url} for connected apps (this {} only).\n",
                    local_computer_noun()
                ));
            }
        } else {
            (options.stderr)("Aiden Remote is off.\n");
        }

        if shutdown.is_cancelled() {
            return Ok(());
        }

        lifetime.mark_serving();
        if let Some(ref analytics) = analytics_run {
            analytics.ready();
        }
        if let Some(ref on_ready) = options.on_ready {
            on_ready();
        }
        if let Some(tx) = on_started {
            drop(tx.send(ServeHandles {
                chats: Arc::clone(&chats),
                scheduler: Arc::clone(&scheduler),
                bots: Arc::clone(&bots),
                background_subagents: Arc::clone(&background_subagents),
                remote: remote.clone(),
            }));
        }
        shutdown.cancelled().await;
        Ok(())
    }
    .await;

    // Drain-then-settle teardown (matches TS serve.ts:137-150):
    // 1. Refuse new commands and stop accepting connections.
    lifetime.begin_drain();
    accept_cancel.cancel();
    // 2. chats.stop() runs FIRST so turn admission closes before any ingress stops.
    chats.stop().await;
    // 3. Settle all surfaces concurrently (Bots, Telegram, Remote+MCP, Scheduler).
    let remote_stop = async {
        if let Some(ref cli_remote) = remote {
            cli_remote.stop().await;
        }
    };
    tokio::join!(
        bots.stop(),
        async {
            drop(background_subagents.shutdown(5_000).await);
        },
        telegram.stop_and_settle(),
        remote_stop,
        scheduler.stop_and_settle(),
    );
    // 4. Wait for every accepted control command to finish and flush its reply.
    lifetime.settle_commands().await;
    idle_cancel.cancel();
    if let Some(handle) = accept_handle {
        drop(handle.await);
    }
    if socket_bound {
        drop(fs::remove_file(&socket_path));
    }
    // 5. Stop background hooks and flush hook state.
    stop_cli_hooks(hooks.as_ref()).await;
    if let Some(analytics) = analytics_run {
        analytics.finish().await;
    }

    run_result
}

struct SinkServerStderr {
    sink: OutputSink,
    is_tty: bool,
}

impl ServerStderr for SinkServerStderr {
    fn write(&self, text: &str) {
        (self.sink)(text);
    }

    fn is_tty(&self) -> bool {
        self.is_tty
    }
}

fn default_analytics_context(
    agent_dir: &Path,
    stderr: OutputSink,
    stderr_is_tty: bool,
    env: &EnvSnapshot,
) -> ServerAnalyticsContext {
    let app_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| agent_dir.to_path_buf());
    ServerAnalyticsContext {
        agent_dir: agent_dir.to_path_buf(),
        app_dir,
        env: env.clone(),
        stderr: Arc::new(SinkServerStderr { sink: stderr, is_tty: stderr_is_tty }),
        build_config: None,
        create_transport: None,
        poster: None,
        now: None,
        random_uuid: None,
        crash_host: None,
        crash_flush_cap_ms: None,
        exit_flush_cap_ms: None,
        opt_out_cap_ms: None,
        rethrow: None,
    }
}

/// Runtime context for [`serve_command`] (TTY flags, writers, daemon launch override, signals).
pub struct ServeCommandContext {
    /// Whether stdout is an interactive terminal (controls startup pairing QR).
    pub stdout_is_tty: bool,
    /// Whether stderr is an interactive terminal (controls analytics notice & service-launch detection).
    pub stderr_is_tty: bool,
    /// Optional terminal width in columns.
    pub terminal_columns: Option<usize>,
    /// Stdout sink.
    pub stdout: OutputSink,
    /// Stderr sink.
    pub stderr: OutputSink,
    /// Optional cancellation token (combined with SIGINT/SIGTERM/SIGHUP when `install_signals` is true).
    pub shutdown: CancellationToken,
    /// Whether to listen for POSIX SIGINT/SIGTERM/SIGHUP.
    pub install_signals: bool,
    /// Optional custom daemon launch spec (passed to [`start_daemon`]).
    pub daemon_launch: Option<crate::serve_lifetime::DaemonLaunchSpec>,
    /// Extra flags appended to the detached daemon `serve` invocation (e.g. `--port <n>`).
    pub daemon_extra_args: Vec<String>,
    /// Optional custom Tailscale port for Remote (defaults to real [`TailscaleController`]).
    pub tailscale: Option<Arc<dyn TailscalePort>>,
    /// Optional custom Bonjour publisher for Remote (defaults to real [`CliBonjourPublisher`]).
    pub bonjour: Option<Arc<dyn BonjourPublisher>>,
    /// Optional candidate ports for Remote.
    pub port_candidates: Option<Vec<u32>>,
    /// Poll interval for startup pairing window.
    pub pairing_poll_interval: Duration,
    /// Optional custom Tailscale address wait probe (defaults to [`crate::reachability::wait_for_tailscale_address`]).
    pub wait_for_tailscale_address: Option<WaitForTailscaleAddressFn>,
    /// Optional custom analytics context (defaults to real server analytics over `agent_dir`).
    pub analytics_context: Option<ServerAnalyticsContext>,
    #[doc(hidden)]
    pub test_hooks: ServeTestHooks,
}

impl ServeCommandContext {
    /// Attaches test-only hooks (hidden from production documentation).
    #[doc(hidden)]
    pub fn with_test_hooks(mut self, hooks: ServeTestHooks) -> Self {
        self.test_hooks = hooks;
        self
    }
}

impl Default for ServeCommandContext {
    fn default() -> Self {
        use std::io::IsTerminal as _;
        Self {
            stdout_is_tty: std::io::stdout().is_terminal(),
            stderr_is_tty: std::io::stderr().is_terminal(),
            terminal_columns: None,
            stdout: Arc::new(|text| {
                print!("{text}");
            }),
            stderr: Arc::new(|text| {
                eprint!("{text}");
            }),
            shutdown: CancellationToken::new(),
            install_signals: false,
            daemon_launch: None,
            daemon_extra_args: Vec::new(),
            tailscale: None,
            bonjour: None,
            port_candidates: None,
            pairing_poll_interval: PAIRING_POLL_INTERVAL,
            wait_for_tailscale_address: None,
            analytics_context: None,
            test_hooks: ServeTestHooks::default(),
        }
    }
}

/// Top-level `aiden serve ...` command (`serveCommand` in `serve-command.ts`).
pub async fn serve_command(
    agent_dir: &Path,
    args: &[String],
    ctx: ServeCommandContext,
    env: &EnvSnapshot,
) -> Result<(), String> {
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        (ctx.stdout)(&format!("{SERVE_USAGE}\n"));
        return Ok(());
    }
    if matches!(args.first().map(String::as_str), Some("stop" | "status")) {
        let sub = args[0].as_str();
        if args.len() != 1 {
            return Err(format!("Usage: aiden serve {sub}"));
        }
        let result = if sub == "stop" {
            let stopped = stop_daemon(agent_dir, DEFAULT_STOP_TIMEOUT, env).await?;
            serde_json::to_value(stopped).map_err(|e| e.to_string())?
        } else {
            let st = daemon_status(agent_dir, env)?;
            let remote = if st.running {
                daemon_remote_summary(agent_dir, STATUS_TIMEOUT, env).await
            } else {
                json!({ "on": false })
            };
            let mut obj = serde_json::to_value(&st).map_err(|e| e.to_string())?;
            if let Some(map) = obj.as_object_mut() {
                map.insert("remote".to_owned(), remote);
            }
            obj
        };
        let pretty = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
        (ctx.stdout)(&format!("{pretty}\n"));
        return Ok(());
    }

    let flags = parse_serve_flags(args)?;
    assert_daemon_socket_path_fits(agent_dir)?;

    let analytics_ctx = ctx
        .analytics_context
        .unwrap_or_else(|| default_analytics_context(agent_dir, Arc::clone(&ctx.stderr), ctx.stderr_is_tty, env));

    if flags.daemon {
        // Detached child has no terminal, so show the one-time notice here before spawning.
        show_server_notice_in_terminal(&analytics_ctx);
        let started = start_daemon(
            agent_dir,
            StartDaemonOptions {
                remote: flags.remote,
                launch: ctx.daemon_launch.clone(),
                extra_args: ctx.daemon_extra_args.clone(),
                ..StartDaemonOptions::default()
            },
            env,
        )
        .await?;
        let remote = daemon_remote_summary(agent_dir, STATUS_TIMEOUT, env).await;
        let mut obj = serde_json::to_value(&started).map_err(|e| e.to_string())?;
        if let Some(map) = obj.as_object_mut() {
            map.insert("remote".to_owned(), remote);
        }
        let pretty = serde_json::to_string_pretty(&obj).map_err(|e| e.to_string())?;
        (ctx.stdout)(&format!("{pretty}\n"));
        return Ok(());
    }

    let launch = resolve_server_launch(env, ctx.stderr_is_tty);
    let analytics = Arc::new(start_server_analytics(launch, &analytics_ctx));

    let shutdown = ctx.shutdown.clone();
    let signal_task = if ctx.install_signals {
        let sig_shutdown = shutdown.clone();
        Some(tokio::spawn(async move {
            let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
            let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();
            let term = async {
                match sigterm.as_mut() {
                    Some(s) => {
                        let _ = s.recv().await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            let hup = async {
                match sighup.as_mut() {
                    Some(s) => {
                        let _ = s.recv().await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                () = sig_shutdown.cancelled() => {}
                _ = tokio::signal::ctrl_c() => sig_shutdown.cancel(),
                () = term => sig_shutdown.cancel(),
                () = hup => sig_shutdown.cancel(),
            }
        }))
    } else {
        None
    };

    let pairing_handle: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>> = Arc::new(Mutex::new(None));
    let on_ready = {
        let agent_dir = agent_dir.to_path_buf();
        let env = env.clone();
        let shutdown = shutdown.clone();
        let stdout = Arc::clone(&ctx.stdout);
        let stderr = Arc::clone(&ctx.stderr);
        let pairing_handle = Arc::clone(&pairing_handle);
        let analytics = Arc::clone(&analytics);
        let stdout_is_tty = ctx.stdout_is_tty;
        let columns = ctx.terminal_columns.or_else(|| env.get("COLUMNS").and_then(|s| s.parse::<usize>().ok()));
        let poll_interval = ctx.pairing_poll_interval;
        let wait_for_tailscale = ctx.wait_for_tailscale_address.clone();
        Arc::new(move || {
            analytics.ready();
            let cleanup_dir = agent_dir.clone();
            tokio::spawn(async move {
                clean_up_retired_insights(&cleanup_dir).await;
            });
            if !flags.remote || flags.pair == PairOption::Off {
                return;
            }
            if !stdout_is_tty {
                if flags.pair_requested
                    && let PairOption::Transport(t) = flags.pair
                {
                    stderr(&format!(
                        "aiden: Not showing a pairing code because output is not a terminal. Run `aiden remote pair {}` from an interactive shell.\n",
                        t.as_str()
                    ));
                }
                return;
            }
            let requested = if flags.pair_requested {
                match flags.pair {
                    PairOption::Transport(t) => Some(t),
                    PairOption::Off => None,
                }
            } else {
                None
            };
            let agent_dir = agent_dir.clone();
            let env = env.clone();
            let shutdown = shutdown.clone();
            let out = Arc::clone(&stdout);
            let err = Arc::clone(&stderr);
            let wait_for_tailscale = wait_for_tailscale.clone();
            let handle = tokio::spawn(async move {
                let _ = show_startup_pairing(
                    &agent_dir,
                    requested,
                    shutdown,
                    StartupPairingOptions {
                        out,
                        err,
                        columns,
                        poll_interval,
                        wait_for_tailscale_address: wait_for_tailscale,
                    },
                    &env,
                )
                .await;
            });
            *pairing_handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
        })
    };

    let result = serve(
        agent_dir,
        shutdown.clone(),
        ServeOptions {
            remote: flags.remote,
            on_ready: Some(on_ready),
            stderr: Arc::clone(&ctx.stderr),
            tailscale: ctx.tailscale,
            bonjour: ctx.bonjour,
            port_candidates: ctx.port_candidates,
            test_hooks: ctx.test_hooks,
            ..ServeOptions::default()
        },
        env,
    )
    .await;

    shutdown.cancel();
    let pending_pairing = pairing_handle.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(handle) = pending_pairing {
        drop(handle.await);
    }
    analytics.finish().await;
    if let Some(task) = signal_task {
        task.abort();
    }
    result
}
