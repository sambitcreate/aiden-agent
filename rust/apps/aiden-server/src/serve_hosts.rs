//! Production `aiden serve` host surfaces (`packages/cli/src/apps.ts`, `apps-display.ts`,
//! `remote.ts`, `remote-chats.ts`, `bots.ts`, `remote-bots.ts`, `workspaces.ts`, `schedules.ts`,
//! `scheduled-inference.ts`, `background-subagents.ts`, and `subagent-process.ts`).
//!
//! Wires the real Rust workspace crates (`aiden-mcp-server`, `aiden-subagents`,
//! `aiden-subagent-tools`, `aiden-remote-host`, `aiden-remote-server`, `aiden-chats`,
//! `aiden-schedule`, `aiden-bots`, `aiden-bot-runtime`, `aiden-analytics`, `aiden-worktrees`,
//! `aiden-hooks`, `aiden-skills`, `aiden-providers`, `aiden-pi-ai`, `aiden-chat-orchestration`)
//! for headless `aiden serve` parity.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_agent_core::{CancelSignal, StreamFn, StreamRequest};
use aiden_chat_orchestration::prompt::sections::prompt_section_device_key;
use aiden_chats::store::ChatStore;
use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
use aiden_core::{Clock, EnvSnapshot, IdSource, SystemClock};
use aiden_git::{ExecPlatform, GitExecutableResolver, GitService, GitServiceOptions};
use aiden_hooks::{HookService, HookServiceDeps, WorktreeSetupHookInput, run_worktree_setup_hooks_with_result};
use aiden_json::{Object, Value, json};
use aiden_mcp_server::{
    AidenMcpAccessLevel, AidenMcpAppProjection, AidenMcpHost, AidenMcpServerProblem, AidenMcpServerStatus,
    aiden_mcp_token_env_name,
};
use aiden_pi_ai::{
    AssistantMessage, AssistantMessageEvent, Content, Message, MessageContent, Model, StopReason, SystemMessage,
    Tool as PiTool, ToolCall, ToolResultMessage, UserMessage,
};
use aiden_remote_host::chat_progress::{ChatProgressService, ProgressCursor};
use aiden_remote_host::chat_progress_agents::AgentRosterProjectionOptions;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::ports::{ChatProgressPort, WorkspacesPort};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::Capability;
use aiden_schedule::service::ScheduledRunTrigger;
use aiden_schedule::types::{ScheduledRun, ScheduledTask};
use aiden_subagent_tools::background::acceptance::run_background_acceptance_gate;
use aiden_subagent_tools::background::worktree_control::{BackgroundWorktreeScope, discard_background_worktree};
use aiden_subagent_tools::watchdog::trust::{SubagentWatchdogService, SubagentWatchdogWorkspaceRef};
use aiden_subagent_tools::workflow::lanes_executor::{
    WorkflowLanesExecutorInput, WorkflowPipelineExecutionResult, execute_workflow_lanes,
};
use aiden_subagent_tools::workflow::resources::{WorkflowResourceTrustStore, register_protected_workflow_trust_root};
use aiden_subagent_tools::workflow::resume_service::{
    PrepareWorkflowResumeInput, PreparedWorkflowResumeV2, RunStoreV2WorkflowResumeAdapter, WorkflowProcessRegistry,
    prepare_workflow_resume_v2,
};
use aiden_subagent_tools::workflow::reuse_core::WorkflowRunRecordV2;
use aiden_subagent_tools::workflow::script_orchestrator::{
    ExecuteWorkflowScriptInput, WorkflowDryValidationResult, WorkflowScriptExecutionResult, WorkflowScriptRequest,
    execute_workflow_script, validate_workflow_script_request,
};
use aiden_subagent_tools::worktree_manager::{SubagentWorktreeManager, SubagentWorktreeManagerDeps};
use aiden_subagents::acceptance::{
    AcceptanceRecordFn, SubagentAcceptanceReviewerDispatchInput, SubagentAcceptanceReviewerRunnerV2,
    SubagentAcceptanceSpec, resolve_subagent_acceptance_policy,
};
use aiden_subagents::agent_discovery::{DiscoverWorkspace, SubagentAgentsService, approve_custom_subagent_on_disk};
use aiden_subagents::agent_memory::{
    AGENT_MEMORY_TOOL_NAME, AgentMemoryStore, CreateSubagentMemoryToolOptions, SubagentMemoryEditResponse,
    SubagentMemoryStoreOptions, SubagentMemoryUserEdit, create_subagent_memory_tool, subagent_memory_root_dir,
};
use aiden_subagents::agent_trust_store::CustomAgentSource;
use aiden_subagents::authority_v2::{SubagentAuthorityV2, SubagentMcpToolScopeV2};
use aiden_subagents::background_runtime::{
    AcceptBackgroundRunInput, BackgroundAcceptanceReceipt, BackgroundChildCompletion, BackgroundChildDriver,
    BackgroundManagementAction, BackgroundManagementRequest, BackgroundManifestMetadata,
    BackgroundSubagentCoordinatorV2, BackgroundSubagentLifecycleV2, BackgroundSubagentNotices,
    BackgroundSubagentStorePort, BoxFuture as SubagentBoxFuture, NoticePostOutcome, NoticePoster,
    SubagentNoticePayload, background_outcome_from_task_result,
};
use aiden_subagents::capability_profile::{SubagentCapabilityRequest, build_subagent_capability_tools};
use aiden_subagents::child_runtime::{
    AssembledChildTool, SUBAGENT_PARTIAL_WORK_NOTE, project_subagent_completed_summary, subagent_partial_work_notes,
};
use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus};
use aiden_subagents::custom_agents::subagent_scope_key_for_workspace;
use aiden_subagents::escalation_v2::{
    CONTACT_SUPERVISOR_TOOL_NAME, MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS, OpenBlockingEscalationInput,
    OpenBlockingRefusal, OpenedBlockingEscalation, ParentEscalationNotice, SubagentEscalationBlockingKind,
    SubagentEscalationKind, SubagentEscalationRegistryV2, SubagentEscalationResolution, SubagentPendingEscalationView,
    format_need_decision_parent_notice, parse_contact_supervisor_params,
};
use aiden_subagents::feature_flag::{
    subagent_agent_memory_enabled, subagent_response_model_verify_enabled, subagent_structured_output_enabled,
};
use aiden_subagents::forked_context::{delete_chat_fork_overflows, subagent_forks_root_dir};
use aiden_subagents::model_selection::{SubagentResponseModelVerification, verify_subagent_response_model};
use aiden_subagents::refinements::{
    RefinementMutationOutcome, ResolveSubagentAgentProfileRuntimeInput, SubagentAgentProfileRuntimeContext,
    SubagentAgentProfileSource, SubagentRefinementStore, resolve_subagent_agent_profile_runtime_context,
    subagent_refinements_root_dir,
};
use aiden_subagents::role_catalog::{
    SubagentCustomAgentPrompt, SubagentRolePromptAuthority, subagent_role_system_prompt,
};
use aiden_subagents::run_store_core::{StorageFactory, SubagentRunStoreError};
use aiden_subagents::run_store_v2::{
    BackgroundSubagentRunV2, ProductionSubagentRunStoreOptions, SUBAGENT_RUNS_V2_DIRECTORY, SubagentAcceptanceRecordV2,
    SubagentRunStoreDispatcher, SubagentRunStoreSelection, SubagentRunStoreV2, SubagentStructuredOutputStatus,
    create_production_subagent_run_store,
};
use aiden_subagents::structured_output::{SUBMIT_RESULT_TOOL_NAME, SubagentStructuredOutputCollector};
use aiden_subagents::supervisor::{SubagentRunIdentity, SupervisorAcceptanceDependencies};
use aiden_subagents::transcript_store::{
    SubagentObservedEvent, SubagentTranscriptFinishStatus, SubagentTranscriptRecorder,
    SubagentTranscriptRecorderOptions, SubagentTranscriptSink, SubagentTranscriptStore, SubagentTranscriptStoreOptions,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunUsageSummaryV2,
    SubagentTranscriptV1, SubagentWorktreeSummary,
};
use futures_util::StreamExt as _;
use rustix::fs::{FlockOperation, flock};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{OnceCell, mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::runtime::{PiRuntime, ProviderBook, build_model};
use crate::serve_parity::mcp_and_oauth::mcp_files_ready;

/// Callback for CLI host log lines.
pub type CliLogSink = Arc<dyn Fn(&str) + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ensures `dir` exists as a private (mode `0o700`) non-symlink directory owned by the current user.
fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(format!("Expected private directory at {}.", dir.display()));
            }
            #[cfg(unix)]
            {
                drop(fs::set_permissions(dir, fs::Permissions::from_mode(0o700)));
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = dir.parent()
                && !parent.as_os_str().is_empty()
                && !parent.exists()
            {
                fs::create_dir_all(parent).map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
            }
            fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
            #[cfg(unix)]
            {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("Cannot secure {}: {e}", dir.display()))?;
            }
            Ok(())
        }
        Err(err) => Err(format!("Cannot inspect {}: {err}", dir.display())),
    }
}

struct FileFlockGuard(File);

impl Drop for FileFlockGuard {
    fn drop(&mut self) {
        let _ignored = flock(&self.0, FlockOperation::Unlock);
    }
}

fn with_exclusive_file_lock<T>(path: &Path, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let mut lock_os = path.as_os_str().to_os_string();
    lock_os.push(".lock");
    let lock_path = PathBuf::from(lock_os);
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    opts.mode(0o600);
    let file = opts.open(&lock_path).map_err(|e| format!("Cannot open lock {}: {e}", lock_path.display()))?;
    flock(&file, FlockOperation::LockExclusive).map_err(|e| format!("Cannot lock {}: {e}", lock_path.display()))?;
    let _guard = FileFlockGuard(file);
    work()
}

fn atomic_write_bytes_0600(file: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        ensure_private_dir(parent)?;
    }
    let parent = file.parent().unwrap_or_else(|| Path::new("."));
    let tmp_name = format!(".{}.{}.tmp", file.file_name().and_then(|s| s.to_str()).unwrap_or("file"), Uuid::new_v4());
    let tmp = parent.join(tmp_name);
    let res: Result<(), String> = (|| {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut f = opts.open(&tmp).map_err(|e| format!("Cannot stage {}: {e}", tmp.display()))?;
        f.write_all(bytes).map_err(|e| format!("Cannot write {}: {e}", tmp.display()))?;
        f.sync_all().map_err(|e| format!("Cannot sync {}: {e}", tmp.display()))?;
        drop(f);
        fs::rename(&tmp, file).map_err(|e| format!("Cannot replace {}: {e}", file.display()))?;
        if let Ok(dir) = File::open(parent) {
            drop(dir.sync_all());
        }
        Ok(())
    })();
    if res.is_err() {
        drop(fs::remove_file(&tmp));
    }
    res
}

fn aj_from_sj(val: &serde_json::Value) -> Value {
    aiden_json::parse(&val.to_string()).unwrap_or(Value::Null)
}

fn sj_from_aj(val: &Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(val)).unwrap_or(serde_json::Value::Null)
}

// =================================================================================================
// 1. MCP Apps Host, `aiden apps`, & Unix Control Socket (`packages/cli/src/apps.ts`, `daemon-control.ts`)
// =================================================================================================

/// `CLI_MCP_DEFAULT_PORT`: first port the headless server's `/mcp` endpoint tries.
pub const CLI_MCP_DEFAULT_PORT: u16 = 49_500;

/// `CLI_MCP_PROVENANCE_FILE`: local-only chat provenance log filename.
pub const CLI_MCP_PROVENANCE_FILE: &str = "aiden-mcp-chat-provenance.json";

/// `CLI_APPS_USAGE`: usage line returned for invalid `aiden apps` arguments.
pub const CLI_APPS_USAGE: &str =
    "Usage: apps list | connect <name> [--access read|supervised] | revoke <app-id> | on | off";

/// Error returned when `aiden apps` runs against `aiden serve --no-remote`.
pub const NO_REMOTE_APPS_ERROR: &str = "Aiden's MCP server is unavailable when `aiden serve` is started with `--no-remote`. Restart `aiden serve` without --no-remote to connect apps.";

/// Warning printed on stderr when `aiden apps connect` outputs JSON to a non-TTY pipe.
pub const CLI_APPS_TOKEN_STDERR_WARNING: &str =
    "aiden: The token is shown only this once — keep it out of logs and chats.\n";

/// `aidenMcpClientSnippets` output (`packages/cli/src/apps-display.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliMcpClientSnippets {
    pub environment: String,
    pub claude: String,
    pub codex: String,
}

/// `aidenMcpClientSnippets(url, token, app)` (`packages/cli/src/apps-display.ts`).
pub fn cli_aiden_mcp_client_snippets(url: &str, token: &str, app_id: &str, app_name: &str) -> CliMcpClientSnippets {
    let variable = aiden_mcp_token_env_name(app_id, app_name);
    let escaped = token.replace('\'', "'\\''");
    CliMcpClientSnippets {
        environment: format!("export {variable}='{escaped}'"),
        claude: format!(
            "claude mcp add --scope user --transport http aiden {url} --header 'Authorization: Bearer ${{{variable}}}'"
        ),
        codex: format!("codex mcp add aiden --url {url} --bearer-token-env-var {variable}"),
    }
}

/// `CliAppConnection` (`packages/cli/src/apps-display.ts`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct CliAppConnection {
    pub app: AidenMcpAppProjection,
    pub token: String,
    pub server: AidenMcpServerStatus,
}

fn local_computer_noun() -> &'static str {
    if cfg!(target_os = "macos") { "Mac" } else { "computer" }
}

/// `renderAppConnection(connection)` (`packages/cli/src/apps-display.ts`).
pub fn render_app_connection(connection: &CliAppConnection) -> String {
    let CliAppConnection { app, token, server } = connection;
    let access_label = match app.access {
        AidenMcpAccessLevel::Supervised => "Supervised",
        AidenMcpAccessLevel::Read => "Read",
    };
    let mut lines = vec![
        format!("Connected {} ({access_label} access, id {}).", app.name, app.id),
        String::new(),
        "Its token is shown only this once. Keep it out of logs and chats:".to_owned(),
        format!("  {token}"),
        String::new(),
    ];
    if server.running
        && let Some(url) = server.url.as_deref()
    {
        let snippets = cli_aiden_mcp_client_snippets(url, token, &app.id, &app.name);
        lines.extend([
            format!("Aiden's MCP server is listening at {url} (this {} only).", local_computer_noun()),
            String::new(),
            "Set the token where Claude Code or Codex runs (for example in your shell profile):".to_owned(),
            format!("  {}", snippets.environment),
            String::new(),
            "Claude Code:".to_owned(),
            format!("  {}", snippets.claude),
            String::new(),
            "Codex:".to_owned(),
            format!("  {}", snippets.codex),
            String::new(),
        ]);
    } else {
        let port = server.port.unwrap_or(CLI_MCP_DEFAULT_PORT);
        let msg = if server.problem == Some(AidenMcpServerProblem::PortInUse) {
            format!("Aiden's MCP server could not start: port {port} is in use. Free it, then run `aiden apps on`.")
        } else {
            "Aiden's MCP server could not start. Check the server's log, then run `aiden apps on`.".to_owned()
        };
        lines.push(msg);
        lines.push(String::new());
    }
    lines.push(format!("Disconnect it any time with `aiden apps revoke {}`.", app.id));
    lines.join("\n")
}

/// `parseConnectArgs` (`packages/cli/src/apps.ts`): counts Unicode scalar values (`chars().count()`),
/// not UTF-16 units.
pub fn parse_cli_apps_connect_args(args: &[&str]) -> Result<(String, AidenMcpAccessLevel), String> {
    let mut words: Vec<&str> = Vec::new();
    let mut access = AidenMcpAccessLevel::Read;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index];
        if arg == "--access" || arg.starts_with("--access=") {
            let value = if arg == "--access" {
                index += 1;
                args.get(index).copied().unwrap_or("")
            } else {
                arg.strip_prefix("--access=").unwrap_or("")
            };
            access = match value {
                "read" => AidenMcpAccessLevel::Read,
                "supervised" => AidenMcpAccessLevel::Supervised,
                _ => return Err("Access is read or supervised.".to_owned()),
            };
        } else if arg.starts_with("--") {
            return Err(CLI_APPS_USAGE.to_owned());
        } else {
            words.push(arg);
        }
        index += 1;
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

/// Result of running one `aiden apps ...` CLI command (JSON stdout + optional stderr warning).
#[derive(Debug, Clone)]
pub struct CliAppsCommandOutput {
    pub json: serde_json::Value,
    pub stderr: String,
}

/// `cliAppsCommand` (`packages/cli/src/apps.ts`).
///
/// Emits [`CLI_APPS_TOKEN_STDERR_WARNING`] on `connect` only when output is piped (`!stdout_is_tty`).
pub async fn cli_apps_command(
    host: Option<&AidenMcpHost>,
    args: &[&str],
    stdout_is_tty: bool,
) -> Result<CliAppsCommandOutput, String> {
    let Some(host) = host else {
        return Err(NO_REMOTE_APPS_ERROR.to_owned());
    };
    let action = args.first().copied().unwrap_or("list");
    let rest = if args.is_empty() { &[] } else { &args[1..] };
    match action {
        "list" => {
            if !rest.is_empty() {
                return Err(CLI_APPS_USAGE.to_owned());
            }
            let server = host.status().await;
            let apps = host.list_apps().await?;
            Ok(CliAppsCommandOutput {
                json: serde_json::json!({ "server": server, "apps": apps }),
                stderr: String::new(),
            })
        }
        "connect" => {
            let (name, access) = parse_cli_apps_connect_args(rest)?;
            host.set_enabled(true).await?;
            let issued = host.issue_app(&name, access).await?;
            let server = host.status().await;
            let stderr = if stdout_is_tty { String::new() } else { CLI_APPS_TOKEN_STDERR_WARNING.to_owned() };
            Ok(CliAppsCommandOutput {
                json: serde_json::json!({
                    "app": issued.app,
                    "token": issued.credential,
                    "server": server,
                }),
                stderr,
            })
        }
        "revoke" => {
            if rest.len() != 1 || rest[0].is_empty() {
                return Err("Usage: apps revoke <app-id> (see `aiden apps list`)".to_owned());
            }
            let revoked = host.revoke_app(rest[0]).await?;
            if !revoked {
                return Err("No connected app has that id. See `aiden apps list`.".to_owned());
            }
            Ok(CliAppsCommandOutput { json: serde_json::json!({ "revoked": revoked }), stderr: String::new() })
        }
        "on" | "off" => {
            if !rest.is_empty() {
                return Err(CLI_APPS_USAGE.to_owned());
            }
            let status = host.set_enabled(action == "on").await?;
            Ok(CliAppsCommandOutput {
                json: serde_json::to_value(status).map_err(|e| e.to_string())?,
                stderr: String::new(),
            })
        }
        _ => Err(CLI_APPS_USAGE.to_owned()),
    }
}

/// Path to the daemon's private Unix control socket (`<agent_dir>/serve.sock`).
pub fn cli_daemon_control_socket_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join("serve.sock")
}

/// Sends an `apps` command to a running daemon over its `0o600` Unix control socket
/// (`packages/cli/src/daemon-control.ts` + `cli.ts`).
pub async fn cli_apps_command_via_socket(
    agent_dir: &Path,
    args: &[&str],
    stdout_is_tty: bool,
) -> Result<CliAppsCommandOutput, String> {
    let sock_path = cli_daemon_control_socket_path(agent_dir);
    let stream = UnixStream::connect(&sock_path)
        .await
        .map_err(|e| format!("Could not connect to Aiden daemon socket {}: {e}", sock_path.display()))?;
    let (read_half, mut write_half) = stream.into_split();
    let req = serde_json::json!({
        "command": "apps",
        "args": args,
    });
    let mut line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    line.push('\n');
    write_half.write_all(line.as_bytes()).await.map_err(|e| e.to_string())?;
    write_half.flush().await.map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(read_half);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).await.map_err(|e| e.to_string())?;
    let resp: serde_json::Value =
        serde_json::from_str(resp_line.trim()).map_err(|e| format!("Invalid daemon response: {e}"))?;
    if let Some(err) = resp.get("error").and_then(serde_json::Value::as_str) {
        return Err(err.to_owned());
    }
    if let Some(result) = resp.get("result") {
        let stderr = if !stdout_is_tty && args.first().copied() == Some("connect") {
            format!("{CLI_APPS_TOKEN_STDERR_WARNING}\n")
        } else {
            String::new()
        };
        return Ok(CliAppsCommandOutput { json: result.clone(), stderr });
    }
    Err("Daemon command failed.".to_owned())
}

// =================================================================================================
// 2. Unified Workspace Store & Missing-Folder Enforcement (`packages/cli/src/workspaces.ts`)
// =================================================================================================

/// Exact Remote missing-folder refusal sentence for `aiden serve`.
pub const SERVER_WORKSPACE_FOLDER_REFUSAL: &str = "This chat's workspace folder is missing on the server. It may have been moved, renamed or deleted, or its drive isn't connected. Put it back, then send again.";

/// Exact refusal when unattended schedule runs on a workspace without explicit `full` access.
pub const UNATTENDED_FULL_ACCESS_REQUIRED: &str = "Unattended work requires the workspace's explicit full access tier.";

/// `workspaceFolderMissingMessage(name)` (`renderer/shared/workspace-folder-presence.ts`).
pub fn workspace_folder_missing_message(workspace_name: &str) -> String {
    format!(
        "The folder for \u{201C}{workspace_name}\u{201D} is missing. It may have been moved, renamed or deleted, or its drive isn't connected. Put it back, or start the chat in another workspace."
    )
}

/// Purpose for `assert_cli_workspace_folder_present`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliWorkspaceFolderPurpose {
    Turn,
    Scheduled,
}

/// Validates a workspace access tier (`"full" | "ask" | "none"`).
pub fn validate_cli_access_tier(access: &str) -> Result<&str, String> {
    match access {
        "full" | "ask" | "none" => Ok(access),
        _ => Err("Invalid workspace access tier.".to_owned()),
    }
}

/// `assertCliWorkspaceFolderPresent` (`packages/cli/src/workspaces.ts`).
///
/// Skips `permission == "none"` so the caller's access check reports
/// [`UNATTENDED_FULL_ACCESS_REQUIRED`] without resolving or surfacing a missing path.
pub fn assert_cli_workspace_folder_present(
    name: &str,
    folder_path: Option<&str>,
    access: &str,
    _has_managed_worktree: bool,
    purpose: CliWorkspaceFolderPurpose,
) -> Result<(), String> {
    if access == "none" {
        return Ok(());
    }
    let Some(path) = folder_path.filter(|p| !p.trim().is_empty()) else {
        return Ok(());
    };
    let is_present = fs::metadata(path).is_ok_and(|meta| meta.is_dir());
    if is_present {
        return Ok(());
    }
    match purpose {
        CliWorkspaceFolderPurpose::Turn => Err(SERVER_WORKSPACE_FOLDER_REFUSAL.to_owned()),
        CliWorkspaceFolderPurpose::Scheduled => Err(workspace_folder_missing_message(name)),
    }
}

/// Registered workspace record stored in `<agent_dir>/workspaces.json`.
///
/// Preserves unknown fields (`scratch`, `memoryEnabled`, `createdAt`, `updatedAt`, etc.) across
/// round-trips via `#[serde(flatten)]`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliWorkspaceRecord {
    pub id: String,
    pub name: String,
    pub folder_path: String,
    pub access: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_worktree: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl CliWorkspaceRecord {
    /// Projects this CLI workspace record into the standard Aiden Workspace JSON shape
    /// (`permission` instead of `access`, preserving `folderPath`, `managedWorktree`, and extras).
    pub fn to_workspace_value(&self) -> Value {
        let mut obj = Object::new();
        for (k, v) in &self.extra {
            obj.insert(k.as_str(), aj_from_sj(v));
        }
        obj.insert("id", self.id.as_str().into());
        obj.insert("name", self.name.as_str().into());
        if !self.folder_path.is_empty() {
            obj.insert("folderPath", self.folder_path.as_str().into());
        }
        obj.insert("permission", self.access.as_str().into());
        if let Some(mw) = &self.managed_worktree {
            obj.insert("managedWorktree", aj_from_sj(mw));
        }
        if !obj.contains_key("createdAt") {
            obj.insert("createdAt", Value::from(0.0));
        }
        if !obj.contains_key("updatedAt") {
            obj.insert("updatedAt", Value::from(0.0));
        }
        Value::Object(obj)
    }
}

fn workspaces_file_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join("workspaces.json")
}

/// Reads CLI workspaces from `<agent_dir>/workspaces.json`.
///
/// Missing file (`NotFound`) returns `Ok(Vec::new())`. Any unreadable or corrupt file returns
/// `Err(...)` instead of silently discarding data, and invalid access tiers are rejected.
pub fn load_cli_workspaces(agent_dir: &Path) -> Result<Vec<CliWorkspaceRecord>, String> {
    let path = workspaces_file_path(agent_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("Cannot read {}: {err}", path.display())),
    };
    let records: Vec<CliWorkspaceRecord> =
        serde_json::from_str(&raw).map_err(|e| format!("Cannot parse {}: {e}", path.display()))?;
    for record in &records {
        validate_cli_access_tier(&record.access)?;
    }
    Ok(records)
}

/// Atomically writes CLI workspaces to `<agent_dir>/workspaces.json` under an exclusive `flock`.
pub fn save_cli_workspaces(agent_dir: &Path, records: &[CliWorkspaceRecord]) -> Result<(), String> {
    for record in records {
        validate_cli_access_tier(&record.access)?;
    }
    let path = workspaces_file_path(agent_dir);
    with_exclusive_file_lock(&path, || {
        let mut body = serde_json::to_string_pretty(records).map_err(|e| e.to_string())?;
        body.push('\n');
        atomic_write_bytes_0600(&path, body.as_bytes())
    })
}

/// Atomically mutates `<agent_dir>/workspaces.json` under an exclusive `flock`.
fn update_cli_workspaces<R>(
    agent_dir: &Path,
    mutate: impl FnOnce(&mut Vec<CliWorkspaceRecord>) -> Result<R, String>,
) -> Result<R, String> {
    let path = workspaces_file_path(agent_dir);
    with_exclusive_file_lock(&path, || {
        let mut records = load_cli_workspaces(agent_dir)?;
        let result = mutate(&mut records)?;
        for record in &records {
            validate_cli_access_tier(&record.access)?;
        }
        let mut body = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
        body.push('\n');
        atomic_write_bytes_0600(&path, body.as_bytes())?;
        Ok(result)
    })
}

/// Registers a folder workspace in `<agent_dir>/workspaces.json` (like `aiden workspace add`).
pub fn cli_workspace_add(agent_dir: &Path, folder: &Path, access: &str) -> Result<CliWorkspaceRecord, String> {
    validate_cli_access_tier(access)?;
    let canonical = fs::canonicalize(folder).map_err(|e| e.to_string())?;
    let name = canonical.file_name().and_then(|n| n.to_str()).unwrap_or("workspace").to_owned();
    let folder_str = canonical.to_string_lossy().into_owned();
    let id = {
        let hash = Sha256::digest(folder_str.as_bytes());
        let hex: String = hash.iter().take(12).map(|b| format!("{b:02x}")).collect();
        format!("cli-{hex}")
    };
    let now_ms = SystemClock::new().now_ms();
    update_cli_workspaces(agent_dir, |all| {
        let existing_extra = all.iter().find(|w| w.id == id).map(|w| w.extra.clone()).unwrap_or_default();
        all.retain(|w| w.id != id);
        let mut extra = existing_extra;
        extra.entry("createdAt".to_owned()).or_insert_with(|| serde_json::json!(now_ms));
        extra.insert("updatedAt".to_owned(), serde_json::json!(now_ms));
        let record = CliWorkspaceRecord {
            id,
            name,
            folder_path: folder_str,
            access: access.to_owned(),
            managed_worktree: None,
            extra,
        };
        all.push(record.clone());
        Ok(record)
    })
}

/// Registers a folder workspace with an explicit ID in `<agent_dir>/workspaces.json`.
pub fn cli_workspace_upsert(
    agent_dir: &Path,
    id: &str,
    name: &str,
    folder: &Path,
    access: &str,
) -> Result<CliWorkspaceRecord, String> {
    validate_cli_access_tier(access)?;
    let canonical = fs::canonicalize(folder).map_err(|e| e.to_string())?;
    let folder_str = canonical.to_string_lossy().into_owned();
    let now_ms = SystemClock::new().now_ms();
    update_cli_workspaces(agent_dir, |all| {
        let existing_extra = all.iter().find(|w| w.id == id).map(|w| w.extra.clone()).unwrap_or_default();
        all.retain(|w| w.id != id);
        let mut extra = existing_extra;
        extra.entry("createdAt".to_owned()).or_insert_with(|| serde_json::json!(now_ms));
        extra.insert("updatedAt".to_owned(), serde_json::json!(now_ms));
        let record = CliWorkspaceRecord {
            id: id.to_owned(),
            name: name.to_owned(),
            folder_path: folder_str,
            access: access.to_owned(),
            managed_worktree: None,
            extra,
        };
        all.push(record.clone());
        Ok(record)
    })
}

/// Updates a workspace's access tier in `<agent_dir>/workspaces.json` (`aiden workspace access`).
pub fn cli_workspace_set_access(
    agent_dir: &Path,
    workspace_id: &str,
    access: &str,
) -> Result<CliWorkspaceRecord, String> {
    if !matches!(access, "full" | "ask" | "none") {
        return Err("Expected access <id> <full|ask|none>.".to_owned());
    }
    let now_ms = SystemClock::new().now_ms();
    update_cli_workspaces(agent_dir, |all| {
        let Some(entry) = all.iter_mut().find(|w| w.id == workspace_id) else {
            return Err("Workspace not found.".to_owned());
        };
        entry.access = access.to_owned();
        entry.extra.insert("updatedAt".to_owned(), serde_json::json!(now_ms));
        Ok(entry.clone())
    })
}

/// Resolves live access tier for a folder path (`accessFor` in `packages/cli/src/workspaces.ts`).
pub fn cli_access_for_path(agent_dir: &Path, cwd: &str) -> String {
    if cwd.is_empty() {
        return "none".to_owned();
    }
    let Ok(canonical) = fs::canonicalize(cwd) else {
        return "none".to_owned();
    };
    let canonical_str = canonical.to_string_lossy();
    let Ok(all) = load_cli_workspaces(agent_dir) else {
        return "none".to_owned();
    };
    let Some(entry) = all.iter().find(|item| item.folder_path == canonical_str.as_ref()) else {
        return "none".to_owned();
    };
    if entry.access == "none" {
        return "none".to_owned();
    }
    if fs::canonicalize(&entry.folder_path).ok().is_none_or(|p| p.to_string_lossy() != entry.folder_path) {
        return "none".to_owned();
    }
    entry.access.clone()
}

type WorkspaceChangeListener = Arc<dyn Fn() + Send + Sync>;

/// Single shared workspace store backed by `<agent_dir>/workspaces.json`.
///
/// Shared by `CliRemoteServeHost` (Remote routes, Turns, HostFeed, MCP, Approvals) and
/// `CliSchedulerHost` so setting `none` through either surface immediately applies everywhere.
#[derive(Clone)]
pub struct CliWorkspaceStore {
    agent_dir: PathBuf,
    listeners: Arc<Mutex<Vec<WorkspaceChangeListener>>>,
}

impl CliWorkspaceStore {
    pub fn new(agent_dir: PathBuf) -> Self {
        Self { agent_dir, listeners: Arc::new(Mutex::new(Vec::new())) }
    }

    pub fn list_records(&self) -> Result<Vec<CliWorkspaceRecord>, String> {
        load_cli_workspaces(&self.agent_dir)
    }

    pub fn get_record(&self, workspace_id: &str) -> Result<Option<CliWorkspaceRecord>, String> {
        Ok(load_cli_workspaces(&self.agent_dir)?.into_iter().find(|w| w.id == workspace_id))
    }

    pub fn workspace_value(&self, workspace_id: &str) -> Option<Value> {
        self.get_record(workspace_id).ok().flatten().map(|r| r.to_workspace_value())
    }

    pub fn folder(&self, workspace_id: &str) -> Option<PathBuf> {
        let rec = self.get_record(workspace_id).ok().flatten()?;
        if rec.folder_path.trim().is_empty() { None } else { Some(PathBuf::from(rec.folder_path)) }
    }

    pub fn set_access(&self, workspace_id: &str, access: &str) -> Result<CliWorkspaceRecord, String> {
        let updated = cli_workspace_set_access(&self.agent_dir, workspace_id, access)?;
        self.notify();
        Ok(updated)
    }

    pub fn on_changed(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        lock(&self.listeners).push(cb);
    }

    fn notify(&self) {
        let cbs = lock(&self.listeners).clone();
        for cb in cbs {
            cb();
        }
    }

    /// Syncs `<agent_dir>/workspaces.json` records into `PortableConfigStores` so crate adapters
    /// (such as `remote_extensions::build`) observe the exact same workspaces.
    pub fn sync_to_portable_stores(&self, stores: &PortableConfigStores) -> Result<(), String> {
        let records = self.list_records()?;
        let values: Vec<Value> = records.iter().map(CliWorkspaceRecord::to_workspace_value).collect();
        stores
            .local
            .update(
                |doc| {
                    let Some(obj) = doc.as_object_mut() else {
                        return Ok(());
                    };
                    obj.insert("workspaces", Value::Array(values.clone()));
                    Ok(())
                },
                &|| true,
                None,
            )
            .map_err(|e| e.to_string())
    }
}

impl WorkspacesPort for CliWorkspaceStore {
    fn list(&self) -> HostResult<Vec<Value>> {
        let records = self.list_records().map_err(HostError::msg)?;
        Ok(records.iter().map(CliWorkspaceRecord::to_workspace_value).collect())
    }
}

impl aiden_memory::MemoryPolicyReader for CliWorkspaceStore {
    fn workspace(&self, id: &str) -> Option<Value> {
        self.workspace_value(id)
    }

    fn settings(&self) -> Value {
        Value::Object(Object::new())
    }
}

// =================================================================================================
// 3. Shared Live-Serve Bridges (used by `serve_startup`)
// =================================================================================================

/// The CLI host owner's Bot capability audience (`CLI_BOT_OWNER_AUDIENCE_ID` in `packages/cli/src/bots.ts`).
pub const CLI_BOT_OWNER_AUDIENCE_ID: &str = "cli:local";

/// Real [`NoticePoster`] appending coalesced background subagent notices onto the target chat
/// (`postNotice` in `packages/cli/src/daemon-chats.ts`).
pub(crate) struct CliChatNoticePoster {
    pub(crate) chat_store: Arc<ChatStore>,
    pub(crate) deletion: Arc<aiden_chats::deletion::ChatDeletionGate>,
    pub(crate) ids: Arc<dyn IdSource>,
    pub(crate) clock: Arc<dyn Clock>,
}

impl NoticePoster for CliChatNoticePoster {
    fn post<'a>(&'a self, payload: SubagentNoticePayload) -> SubagentBoxFuture<'a, NoticePostOutcome> {
        Box::pin(async move {
            if self.deletion.is_deleting(&payload.chat_id) {
                return NoticePostOutcome::Dropped;
            }
            if !matches!(self.chat_store.get(&payload.chat_id), Ok(Some(_))) {
                return NoticePostOutcome::Dropped;
            }
            let tone = aiden_shared::follow_through::AgentNoticeTone::parse(&payload.tone)
                .unwrap_or(aiden_shared::follow_through::AgentNoticeTone::Info);
            let title = if payload.title.trim().is_empty() { "Subagent update" } else { payload.title.as_str() };
            let notice = aiden_shared::follow_through::agent_notice(
                aiden_shared::follow_through::AgentNoticeSource::Subagent,
                tone,
                title,
                &payload.summary,
                payload.outside,
            )
            .ok()
            .map(|n| n.to_value());
            let mut msg = Object::new();
            msg.insert("id", Value::from(self.ids.uuid()));
            msg.insert("role", Value::from("user"));
            msg.insert("content", Value::from(payload.text));
            msg.insert("timestamp", Value::Number(self.clock.now_ms() as f64));
            if let Some(notice_val) = notice {
                msg.insert("notice", notice_val);
            }
            match self.chat_store.append_message(
                &payload.chat_id,
                &Value::Object(msg),
                aiden_chats::store::AppendMeta::default(),
            ) {
                Ok(_) => NoticePostOutcome::Recorded,
                Err(_) => NoticePostOutcome::Dropped,
            }
        })
    }
}

///
/// `resume_workflow` intentionally returns `Ok(None)` (`404`) because `aiden serve` chat turns
/// declare no subagent tool.
pub(crate) struct CliChatProgressPort {
    pub(crate) service: Arc<ChatProgressService>,
}

impl ChatProgressPort for CliChatProgressPort {
    fn task_snapshot<'a>(&'a self, device_id: &'a str, chat_id: &'a str) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async move { self.service.task_snapshot(device_id, chat_id).await.map(Some) })
    }

    fn agent_roster(&self, device_id: &str, chat_id: &str, turn_id: Option<&str>) -> HostResult<Option<Value>> {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(self.service.agent_roster(
                device_id,
                chat_id,
                turn_id,
                AgentRosterProjectionOptions::default(),
            ))
        })
        .map(Some)
    }

    fn open_stream<'a>(
        &'a self,
        device_id: &'a str,
        chat_id: &'a str,
        grants: &'a [Capability],
        after: u64,
        epoch: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<Option<Box<dyn ProgressCursor>>>> {
        Box::pin(async move {
            let stream = self.service.open_events(device_id, chat_id, grants, after, epoch).await?;
            Ok(Some(Box::new(stream) as Box<dyn ProgressCursor>))
        })
    }

    fn interrupt_agent(&self, device_id: &str, chat_id: &str, agent_id: &str) -> HostResult<Option<Value>> {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(self.service.interrupt_agent(
                device_id,
                chat_id,
                agent_id,
                AgentRosterProjectionOptions::default(),
            ))
        })
        .map(Some)
    }

    fn steer_agent(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        instruction: &str,
    ) -> HostResult<Option<Value>> {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(self.service.steer_agent(
                device_id,
                chat_id,
                agent_id,
                instruction,
                AgentRosterProjectionOptions::default(),
            ))
        })
        .map(Some)
    }

    fn discard_agent_worktree(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        confirmed: bool,
    ) -> HostResult<Option<Value>> {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(self.service.discard_agent_worktree(
                device_id,
                chat_id,
                agent_id,
                confirmed,
                AgentRosterProjectionOptions::default(),
            ))
        })
        .map(Some)
    }

    fn answer_agent_question(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        question_id: &str,
        reply: &Value,
    ) -> HostResult<Option<Value>> {
        let reply_str = reply.as_str().unwrap_or("");
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(self.service.answer_agent_question(
                device_id,
                chat_id,
                agent_id,
                question_id,
                reply_str,
                AgentRosterProjectionOptions::default(),
            ))
        })
        .map(Some)
    }

    fn resume_workflow(&self, _device_id: &str, _chat_id: &str, _workflow_id: &str) -> HostResult<Option<Value>> {
        Ok(None)
    }
}

pub(crate) fn load_cli_mcp_servers_for_pool(path: &Path) -> Vec<aiden_mcp::server::McpServer> {
    let raw = path.parent().filter(|dir| mcp_files_ready(dir)).and_then(|_| fs::read_to_string(path).ok());
    let Some(doc) = raw.and_then(|raw| aiden_json::parse(&raw).ok()) else {
        return Vec::new();
    };
    aiden_chat_orchestration::mcp::load_mcp_servers_from_value(&doc)
}

/// Callback for executing durable Bot routines (`task.bot_id.is_some()`).
pub type CliBotRoutineExecutorFn = Arc<
    dyn Fn(
            ScheduledTask,
            Option<String>,
            ScheduledRunTrigger,
            CancellationToken,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledRun, String>> + Send>>
        + Send
        + Sync,
>;

// =================================================================================================
// 6. `CliBackgroundSubagents` & Real `run_cli_subagent`
//    (`packages/cli/src/background-subagents.ts`, `subagent-process.ts`)
// =================================================================================================

/// `assertCliBackgroundToolAuthority` (`packages/cli/src/background-subagents.ts`).
pub fn assert_cli_background_tool_authority(
    authority: &SubagentAuthorityV2,
    current: Option<&SubagentAuthorityV2>,
    now: impl Fn() -> i64,
    aborted: bool,
) -> Result<(), String> {
    if aborted {
        return Err("Subagent cancelled.".to_owned());
    }
    let timestamp = now();
    let Some(cur) = current else {
        return Err("Background subagent authority expired or was revoked.".to_owned());
    };
    if cur.run_id != authority.run_id
        || cur.grant_id != authority.grant_id
        || cur.authority_revision != authority.authority_revision
        || cur.chat_id != authority.chat_id
        || cur.workspace_id != authority.workspace_id
        || cur.execution != SubagentExecutionModeV2::Background
        || cur.expires_at <= timestamp
    {
        return Err("Background subagent authority expired or was revoked.".to_owned());
    }
    Ok(())
}

/// Chat record fields checked by [`answer_cli_remote_agent_question`].
#[derive(Debug, Clone)]
pub struct CliRemoteQuestionChat {
    pub id: String,
    pub workspace_id: Option<String>,
    pub bot_id: Option<String>,
    pub ephemeral: bool,
    pub has_owner: bool,
}

/// Fail-closed Remote Rev 74 (`agents:questions-v1`) question-answer guard
/// (`answerCliRemoteAgentQuestion` in `packages/cli/src/background-subagents.ts`).
#[allow(clippy::too_many_arguments, reason = "matches TS answerCliRemoteAgentQuestion seam")]
pub fn answer_cli_remote_agent_question(
    chat_id: &str,
    run_id: &str,
    escalation_id: &str,
    reply: &str,
    chat: Option<&CliRemoteQuestionChat>,
    workspace_permission: Option<&str>,
    resolve_workspace_id: impl Fn(Option<&str>) -> String,
    answer_escalation: impl Fn(&str, &str, &str, &str, &str) -> bool,
) -> bool {
    let Some(chat) = chat else {
        return false;
    };
    if chat.id != chat_id || chat.bot_id.is_some() || chat.ephemeral || chat.has_owner {
        return false;
    }
    let workspace_id = resolve_workspace_id(chat.workspace_id.as_deref());
    let Some(permission) = workspace_permission else {
        return false;
    };
    if permission == "none" {
        return false;
    }
    answer_escalation(chat_id, &workspace_id, run_id, escalation_id, reply)
}

/// Bridges `Arc<SubagentRunStoreV2>` to `BackgroundSubagentStorePort`.
struct RunStoreV2BackgroundAdapter(Arc<SubagentRunStoreV2>);

impl BackgroundSubagentStorePort for RunStoreV2BackgroundAdapter {
    fn get<'a>(&'a self, run_id: &'a str) -> SubagentBoxFuture<'a, Result<Option<BackgroundSubagentRunV2>, String>> {
        Box::pin(async move { self.0.background_get(run_id).await.map_err(|e| e.0) })
    }

    fn put<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        expected_revision: Option<u64>,
    ) -> SubagentBoxFuture<'a, Result<bool, String>> {
        Box::pin(async move { self.0.background_put(run, expected_revision).await.map_err(|e| e.0) })
    }

    fn list<'a>(&'a self) -> SubagentBoxFuture<'a, Result<Vec<BackgroundSubagentRunV2>, String>> {
        Box::pin(async move { self.0.background_list().await.map_err(|e| e.0) })
    }
}

/// Persists [`SubagentTranscriptV1`] snapshots directly to [`SubagentTranscriptStore`].
struct StoreTranscriptSink {
    store: Arc<SubagentTranscriptStore>,
    chat_id: String,
}

impl SubagentTranscriptSink for StoreTranscriptSink {
    fn persist<'a>(
        &'a self,
        transcript: SubagentTranscriptV1,
        _is_final: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        let store = Arc::clone(&self.store);
        let chat_id = self.chat_id.clone();
        Box::pin(async move { store.write(&chat_id, &transcript).await })
    }
}

/// Callback invoked whenever a pending escalation opens or settles.
pub type CliEscalationEventFn = Arc<dyn Fn(&SubagentPendingEscalationView) + Send + Sync>;

/// Callback invoked whenever pending escalations for a chat change.
pub type CliEscalationChangedFn = Arc<dyn Fn(&str, &[SubagentPendingEscalationView]) + Send + Sync>;

/// Observable wrapper around [`SubagentEscalationRegistryV2`] that fires open/settle hooks,
/// notifies chat escalation listeners, and posts `need_decision` notices on EVERY settlement path
/// (human answer, parent steer, cancellation, and timeout).
pub struct CliEscalationRegistry {
    inner: Arc<SubagentEscalationRegistryV2>,
    listeners: Arc<Mutex<Vec<CliEscalationChangedFn>>>,
    on_opened: Option<CliEscalationEventFn>,
    on_settled: Option<CliEscalationEventFn>,
    notices: Arc<Mutex<Option<Arc<BackgroundSubagentNotices>>>>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl CliEscalationRegistry {
    fn new(
        inner: Arc<SubagentEscalationRegistryV2>,
        listeners: Arc<Mutex<Vec<CliEscalationChangedFn>>>,
        on_opened: Option<CliEscalationEventFn>,
        on_settled: Option<CliEscalationEventFn>,
        notices: Arc<Mutex<Option<Arc<BackgroundSubagentNotices>>>>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self { inner, listeners, on_opened, on_settled, notices, now }
    }

    fn notify_chat(&self, chat_id: &str) {
        let pending = self.inner.list_pending_for_chat(chat_id);
        let cbs = lock(&self.listeners).clone();
        for cb in cbs {
            cb(chat_id, &pending);
        }
    }

    pub fn open_blocking(
        &self,
        input: OpenBlockingEscalationInput,
    ) -> Result<Result<OpenedBlockingEscalation, OpenBlockingRefusal>, String> {
        let result = self.inner.open_blocking(input)?;
        let Ok(opened) = result else {
            return Ok(result);
        };
        let view = opened.view.clone();
        if let Some(cb) = &self.on_opened {
            cb(&view);
        }
        self.notify_chat(&view.chat_id);

        if view.kind == SubagentEscalationBlockingKind::NeedDecision
            && view.execution == SubagentExecutionModeV2::Background
            && let Some(notices) = lock(&self.notices).clone()
        {
            let (title, summary, detail) = format_need_decision_parent_notice(&view);
            let notice = ParentEscalationNotice {
                escalation_id: view.escalation_id.clone(),
                title,
                summary,
                detail,
                outside: false,
            };
            let chat_id = view.chat_id.clone();
            let run_id = view.run_id.clone();
            tokio::spawn(async move {
                let _ = notices.post_escalation_notice(&chat_id, &run_id, notice).await;
            });
        }

        // Observe ANY settlement path (human answer, parent steer via coordinator, cancel, or timeout)
        // so listeners always fire once the escalation leaves pending state.
        let (tx, rx) = oneshot::channel();
        let inner = Arc::clone(&self.inner);
        let listeners = Arc::clone(&self.listeners);
        let on_settled = self.on_settled.clone();
        let now_fn = Arc::clone(&self.now);
        let settled_view = view.clone();
        let wait_ms = (view.expires_at.saturating_sub((self.now)())).max(1) as u64;
        tokio::spawn(async move {
            let resolution = tokio::select! {
                res = opened.wait => match res {
                    Ok(r) => r,
                    Err(_) => SubagentEscalationResolution::Cancelled { reason: "Escalation dropped.".to_owned() },
                },
                () = tokio::time::sleep(Duration::from_millis(wait_ms)) => {
                    let _ = now_fn();
                    inner.remove_timed_out(&settled_view.escalation_id);
                    SubagentEscalationResolution::TimedOut
                }
            };
            if let Some(cb) = &on_settled {
                cb(&settled_view);
            }
            let pending = inner.list_pending_for_chat(&settled_view.chat_id);
            let cbs = lock(&listeners).clone();
            for cb in cbs {
                cb(&settled_view.chat_id, &pending);
            }
            drop(tx.send(resolution));
        });

        Ok(Ok(OpenedBlockingEscalation { view, wait: rx }))
    }

    pub fn record_progress_update(&self, run_id: &str) -> Result<usize, String> {
        self.inner.record_progress_update(run_id)
    }

    pub fn answer_human(
        &self,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
        escalation_id: &str,
        raw_reply: &str,
    ) -> Result<SubagentPendingEscalationView, String> {
        // Settlement callbacks fire once from the waiter spawned in `open_blocking`.
        self.inner.answer_human(chat_id, workspace_id, run_id, escalation_id, raw_reply)
    }

    pub fn answer_via_parent_steer(
        &self,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
        instruction: &str,
    ) -> Result<Option<SubagentPendingEscalationView>, String> {
        // Settlement callbacks fire once from the waiter spawned in `open_blocking`.
        self.inner.answer_via_parent_steer(chat_id, workspace_id, run_id, instruction)
    }

    pub fn cancel_run(&self, run_id: &str, reason: &str) -> bool {
        self.inner.cancel_run(run_id, reason)
    }

    pub fn cancel_chat(&self, chat_id: &str, reason: &str) -> usize {
        let count = self.inner.cancel_chat(chat_id, reason);
        if count > 0 {
            self.notify_chat(chat_id);
        }
        count
    }

    pub fn expire_due(&self) -> usize {
        self.inner.expire_due()
    }

    pub fn list_pending_for_chat(&self, chat_id: &str) -> Vec<SubagentPendingEscalationView> {
        self.inner.list_pending_for_chat(chat_id)
    }

    pub fn list_pending_for_scope(&self, chat_id: &str, workspace_id: &str) -> Vec<SubagentPendingEscalationView> {
        self.inner.list_pending_for_scope(chat_id, workspace_id)
    }

    pub fn get_pending_for_run(
        &self,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
    ) -> Option<SubagentPendingEscalationView> {
        self.inner.get_pending_for_run(chat_id, workspace_id, run_id)
    }

    pub fn pending_count(&self) -> usize {
        self.inner.pending_count()
    }
}

/// Scope selector for [`CliMemoryRefinementsService`] (`{ kind: "user" } | { kind: "workspace", workspaceId }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAgentMemoryScope {
    User,
    Workspace { workspace_id: String },
}

/// Electron-free memory & refinements service (`createSubagentMemoryRefinementsService` in TS).
pub struct CliMemoryRefinementsService {
    memory_store: Arc<AgentMemoryStore>,
    refinement_store: Arc<SubagentRefinementStore>,
    workspaces: Vec<DiscoverWorkspace>,
}

impl CliMemoryRefinementsService {
    fn resolve_scope_key(&self, scope: &CliAgentMemoryScope) -> Result<String, String> {
        match scope {
            CliAgentMemoryScope::User => Ok("user".to_owned()),
            CliAgentMemoryScope::Workspace { workspace_id } => {
                let ws = self
                    .workspaces
                    .iter()
                    .find(|w| w.workspace_id.as_deref() == Some(workspace_id.as_str()))
                    .ok_or_else(|| format!("Workspace '{workspace_id}' not found."))?;
                let canonical = fs::canonicalize(&ws.workspace_root).map_err(|e| e.to_string())?;
                subagent_scope_key_for_workspace(Some(&canonical))
            }
        }
    }

    pub fn edit_memory(
        &self,
        agent_name: &str,
        scope: &CliAgentMemoryScope,
        edit: &SubagentMemoryUserEdit,
    ) -> Result<SubagentMemoryEditResponse, String> {
        let scope_key = self.resolve_scope_key(scope)?;
        self.memory_store.edit(&scope_key, agent_name, edit)
    }

    pub fn apply_refinement(
        &self,
        agent_name: &str,
        scope: &CliAgentMemoryScope,
        text: &str,
        summary: Option<&str>,
    ) -> Result<RefinementMutationOutcome, String> {
        let scope_key = self.resolve_scope_key(scope)?;
        self.refinement_store.apply(&scope_key, agent_name, text, summary)
    }
}

/// Safe-boundary hook invoked between turns to drain pending coordinator steers.
pub type SafeBoundaryFn = Arc<dyn Fn() -> SubagentBoxFuture<'static, ()> + Send + Sync>;

/// Input handed to a CLI background child runner callback.
pub struct CliBackgroundChildInput {
    pub run_id: String,
    pub authority: SubagentAuthorityV2,
    pub current_authority: Arc<dyn Fn() -> Option<SubagentAuthorityV2> + Send + Sync>,
    pub task: String,
    pub role: SubagentRole,
    pub label: String,
    pub provider_id: Option<String>,
    pub model_id: String,
    pub output_schema: Option<serde_json::Value>,
    pub acceptance: Option<SubagentAcceptanceSpec>,
    pub workspace_root: String,
    pub permission: String,
    pub cancel: CancellationToken,
    pub steer_rx: Option<mpsc::UnboundedReceiver<String>>,
    pub safe_boundary: Option<SafeBoundaryFn>,
    pub has_contact_supervisor: bool,
    pub transcript: Option<Arc<SubagentTranscriptRecorder>>,
}

/// Callback executing a background subagent child.
pub type CliBackgroundChildFn = Arc<
    dyn Fn(CliBackgroundChildInput) -> SubagentBoxFuture<'static, Result<SubagentTaskResult, String>> + Send + Sync,
>;

/// Callback running an independent acceptance reviewer.
pub type CliAcceptanceReviewerFn = Arc<
    dyn Fn(SubagentAcceptanceReviewerDispatchInput) -> SubagentBoxFuture<'static, SubagentTaskResult> + Send + Sync,
>;

/// Callback invoked when a background run settles.
pub type CliBackgroundTerminalFn = Arc<dyn Fn(&BackgroundSubagentRunV2) + Send + Sync>;

/// Callback invoked when a background run snapshot updates.
pub type CliBackgroundSnapshotFn = Arc<dyn Fn(&SubagentRunSnapshotV2) + Send + Sync>;

/// Options for [`CliBackgroundSubagents::new`].
#[derive(Default)]
pub struct CliBackgroundSubagentsOptions {
    pub environment: HashMap<String, String>,
    pub config_dir: Option<PathBuf>,
    pub storage_factory: Option<StorageFactory>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub run_child: Option<CliBackgroundChildFn>,
    pub run_acceptance_reviewer: Option<CliAcceptanceReviewerFn>,
    pub on_terminal: Option<CliBackgroundTerminalFn>,
    pub on_snapshot: Option<CliBackgroundSnapshotFn>,
    pub on_escalation_raised: Option<CliEscalationEventFn>,
    pub on_escalation_settled: Option<CliEscalationEventFn>,
    pub on_escalation_changed: Option<CliEscalationChangedFn>,
    pub notice_poster: Option<Arc<dyn NoticePoster>>,
    pub home_dir: Option<PathBuf>,
    pub workspaces: Vec<DiscoverWorkspace>,
    /// Optional callback receiving worktree setup hook notices (defaults to stderr).
    pub on_worktree_hook_notice: Option<CliLogSink>,
    /// Optional custom `StreamFn` used by the default background child runner and acceptance
    /// reviewer (when `None`, resolves providers from `config_dir` / `agent_dir` via `PiRuntime`).
    pub stream_fn: Option<Arc<dyn StreamFn>>,
}

/// Launch request for [`CliBackgroundSubagents::launch`].
pub struct CliBackgroundLaunchInput {
    pub authority: SubagentAuthorityV2,
    pub snapshot: SubagentRunSnapshotV2,
    pub task: String,
    pub group_id: Option<String>,
    pub output_schema: Option<serde_json::Value>,
    pub output_schema_digest: Option<String>,
    pub acceptance: Option<SubagentAcceptanceSpec>,
    pub acceptance_policy_digest: Option<String>,
    pub workspace_root: String,
}

#[derive(Clone)]
struct LaunchMeta {
    output_schema: Option<serde_json::Value>,
    acceptance: Option<SubagentAcceptanceSpec>,
    workspace_root: String,
    provider_id: Option<String>,
    model_id: String,
}

/// RAII cleanup guard ensuring `pending_launches`, `cancellations`, and `steers` are always
/// removed even when a child returns an error or panics.
struct RunCleanupGuard {
    run_id: String,
    pending_launches: Arc<Mutex<HashMap<String, LaunchMeta>>>,
    cancellations: Arc<Mutex<HashMap<String, CancellationToken>>>,
    steers: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<String>>>>,
    active_run_chats: Arc<Mutex<HashMap<String, String>>>,
}

impl Drop for RunCleanupGuard {
    fn drop(&mut self) {
        lock(&self.pending_launches).remove(&self.run_id);
        lock(&self.cancellations).remove(&self.run_id);
        lock(&self.steers).remove(&self.run_id);
        lock(&self.active_run_chats).remove(&self.run_id);
    }
}

struct CliBackgroundDriver {
    run_child: CliBackgroundChildFn,
    run_acceptance_reviewer: Option<CliAcceptanceReviewerFn>,
    store_v2: Option<Arc<SubagentRunStoreV2>>,
    lifecycle: Arc<BackgroundSubagentLifecycleV2>,
    coordinator: Arc<Mutex<Option<Arc<BackgroundSubagentCoordinatorV2>>>>,
    transcript_store: Arc<SubagentTranscriptStore>,
    pending_launches: Arc<Mutex<HashMap<String, LaunchMeta>>>,
    cancellations: Arc<Mutex<HashMap<String, CancellationToken>>>,
    steers: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<String>>>>,
    active_run_chats: Arc<Mutex<HashMap<String, String>>>,
    on_terminal: Option<CliBackgroundTerminalFn>,
    on_snapshot: Option<CliBackgroundSnapshotFn>,
    notices: Arc<Mutex<Option<Arc<BackgroundSubagentNotices>>>>,
}

impl BackgroundChildDriver for CliBackgroundDriver {
    fn create_child(&self, run: &BackgroundSubagentRunV2) -> Result<(), String> {
        lock(&self.cancellations).insert(run.snapshot.run_id.clone(), CancellationToken::new());
        lock(&self.active_run_chats).insert(run.snapshot.run_id.clone(), run.snapshot.chat_id.clone());
        Ok(())
    }

    fn start_child<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        full_task: String,
        safe_boundary: SafeBoundaryFn,
    ) -> SubagentBoxFuture<'a, Result<BackgroundChildCompletion, String>> {
        Box::pin(async move {
            let run_id = run.snapshot.run_id.clone();
            let _cleanup = RunCleanupGuard {
                run_id: run_id.clone(),
                pending_launches: Arc::clone(&self.pending_launches),
                cancellations: Arc::clone(&self.cancellations),
                steers: Arc::clone(&self.steers),
                active_run_chats: Arc::clone(&self.active_run_chats),
            };
            let cancel = lock(&self.cancellations).get(&run_id).cloned().unwrap_or_else(CancellationToken::new);
            let meta = lock(&self.pending_launches)
                .get(&run_id)
                .cloned()
                .ok_or_else(|| format!("Missing launch metadata (workspace root) for background run {run_id}."))?;

            if let Some(cb) = &self.on_snapshot {
                cb(&run.snapshot);
            }

            let (steer_tx, steer_rx) = mpsc::unbounded_channel();
            lock(&self.steers).insert(run_id.clone(), steer_tx);

            let transcript_sink = Arc::new(StoreTranscriptSink {
                store: Arc::clone(&self.transcript_store),
                chat_id: run.snapshot.chat_id.clone(),
            });
            let transcript = Arc::new(SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new(
                run_id.clone(),
                full_task.clone(),
                transcript_sink,
            )));

            let lifecycle_for_auth = Arc::clone(&self.lifecycle);
            let run_id_for_auth = run_id.clone();
            let fallback_auth = run.manifest.authority.clone();
            let cancel_for_auth = cancel.clone();
            let current_authority: Arc<dyn Fn() -> Option<SubagentAuthorityV2> + Send + Sync> = Arc::new(move || {
                if cancel_for_auth.is_cancelled() {
                    return None;
                }
                let live = tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(lifecycle_for_auth.get(&run_id_for_auth))
                });
                match live {
                    Ok(Some(rec)) if !rec.snapshot.state.is_terminal() => Some(rec.manifest.authority),
                    Ok(Some(_)) => None,
                    _ => Some(fallback_auth.clone()),
                }
            });

            let chosen_provider_id = meta.provider_id.clone().or_else(|| run.snapshot.provider_id.clone());
            let chosen_model_id =
                if meta.model_id.is_empty() { run.snapshot.model_id.clone() } else { meta.model_id.clone() };
            let child_input = CliBackgroundChildInput {
                run_id: run_id.clone(),
                authority: run.manifest.authority.clone(),
                current_authority,
                task: full_task.clone(),
                role: run.snapshot.role,
                label: run.snapshot.label.clone(),
                provider_id: chosen_provider_id.clone(),
                model_id: chosen_model_id.clone(),
                output_schema: meta.output_schema.clone(),
                acceptance: meta.acceptance.clone(),
                workspace_root: meta.workspace_root.clone(),
                permission: "ask".to_owned(),
                cancel: cancel.clone(),
                steer_rx: Some(steer_rx),
                safe_boundary: Some(safe_boundary),
                has_contact_supervisor: true,
                transcript: Some(Arc::clone(&transcript)),
            };
            let raw_result = (self.run_child)(child_input).await?;
            let tx_status = match raw_result.status {
                SubagentTaskStatus::Completed => SubagentTranscriptFinishStatus::Completed,
                SubagentTaskStatus::Interrupted => SubagentTranscriptFinishStatus::Cancelled,
                SubagentTaskStatus::Failed | SubagentTaskStatus::TimedOut => SubagentTranscriptFinishStatus::Failed,
            };
            let _ = transcript.finish(tx_status).await;

            // Run Slice B2 acceptance gate if acceptance spec or policy applies.
            let final_result = if let Some(spec) = meta.acceptance.clone() {
                let _policy =
                    resolve_subagent_acceptance_policy(aiden_subagents::acceptance::ResolveAcceptancePolicyInput {
                        role: run.snapshot.role,
                        execution: run.manifest.authority.execution,
                        workspace_write: run.manifest.authority.capabilities.workspace_write,
                        shell: run.manifest.authority.capabilities.shell,
                        spec: Some(&spec),
                        enabled: true,
                    });
                let coord = lock(&self.coordinator).clone();
                if let Some(coordinator) = coord {
                    struct CliReviewerAdapter {
                        reviewer: CliAcceptanceReviewerFn,
                        parent_provider_id: Option<String>,
                        parent_model_id: String,
                    }
                    impl SubagentAcceptanceReviewerRunnerV2 for CliReviewerAdapter {
                        fn run<'a>(
                            &'a self,
                            mut input: SubagentAcceptanceReviewerDispatchInput,
                        ) -> SubagentBoxFuture<'a, Result<SubagentTaskResult, String>> {
                            if input.request.model.is_none() && !self.parent_model_id.trim().is_empty() {
                                let spec =
                                    match self.parent_provider_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                                        Some(pid) => format!("{pid}/{}", self.parent_model_id.trim()),
                                        None => self.parent_model_id.trim().to_owned(),
                                    };
                                input.request.model = Some(spec);
                            }
                            let f = Arc::clone(&self.reviewer);
                            Box::pin(async move { Ok(f(input).await) })
                        }
                    }
                    let store_for_record = self.store_v2.clone();
                    let reviewer = self.run_acceptance_reviewer.clone();
                    let parent_provider_id = chosen_provider_id.clone();
                    let parent_model_id = chosen_model_id.clone();
                    let deps = SupervisorAcceptanceDependencies {
                        run_reviewer: reviewer.map(|rev| {
                            Arc::new(CliReviewerAdapter { reviewer: rev, parent_provider_id, parent_model_id })
                                as Arc<dyn SubagentAcceptanceReviewerRunnerV2>
                        }),
                        record_acceptance: store_for_record.map(|store| {
                            Arc::new(move |record: SubagentAcceptanceRecordV2| {
                                let store = Arc::clone(&store);
                                Box::pin(async move {
                                    drop(store.upsert_acceptance_record(record).await);
                                }) as SubagentBoxFuture<'static, ()>
                            }) as AcceptanceRecordFn
                        }),
                        ..SupervisorAcceptanceDependencies::default()
                    };
                    let identity = SubagentRunIdentity {
                        run_id: run_id.clone(),
                        child_id: run.snapshot.child_id.clone(),
                        group_id: run.group_id.clone().unwrap_or_else(|| run.snapshot.group_id.clone()),
                    };
                    let request = SubagentTaskRequest {
                        previous_run_id: None,
                        role: run.snapshot.role,
                        label: run.snapshot.label.clone(),
                        task: full_task.clone(),
                        max_turns: None,
                        capabilities: None,
                        model: None,
                        effort: None,
                        worktree: None,
                        output_schema: meta.output_schema.clone(),
                        acceptance: serde_json::to_value(&spec).ok(),
                        agent: None,
                    };
                    run_background_acceptance_gate(
                        coordinator,
                        deps,
                        &identity,
                        &request,
                        &run.manifest.authority,
                        raw_result,
                        meta.workspace_root.clone(),
                        cancel,
                    )
                    .await
                } else {
                    raw_result
                }
            } else {
                raw_result
            };

            Ok(background_outcome_from_task_result(&final_result))
        })
    }

    fn deliver_steer(&self, run_id: &str, instruction: &str) {
        if let Some(tx) = lock(&self.steers).get(run_id) {
            drop(tx.send(instruction.to_owned()));
        }
    }

    fn stop_child(&self, run_id: &str, _reason: &str) {
        if let Some(token) = lock(&self.cancellations).get(run_id) {
            token.cancel();
        }
    }

    fn on_terminal(&self, run: &BackgroundSubagentRunV2) {
        lock(&self.active_run_chats).remove(&run.snapshot.run_id);
        if let Some(cb) = &self.on_snapshot {
            cb(&run.snapshot);
        }
        if let Some(cb) = &self.on_terminal {
            cb(run);
        }
        let notices = lock(&self.notices).clone();
        if let Some(notices) = notices {
            let run = run.clone();
            tokio::spawn(async move {
                if notices.on_terminal(&run).await {
                    let chat_id = run.snapshot.chat_id.clone();
                    let group_id = run.group_id.clone().unwrap_or_else(|| run.snapshot.group_id.clone());
                    tokio::time::sleep(Duration::from_millis(
                        aiden_subagents::background_runtime::SUBAGENT_NOTICE_COALESCE_MS,
                    ))
                    .await;
                    drop(notices.flush_group(&chat_id, &group_id).await);
                }
            });
        }
    }
}

/// Scoped in-memory metadata map (`runId` -> `(chatId, workspaceId, T)`), matching TS runtime-core.
struct ScopedRunMap<T>(Mutex<HashMap<String, (String, String, T)>>);

impl<T: Clone> ScopedRunMap<T> {
    fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }

    fn insert(&self, run_id: &str, chat_id: &str, workspace_id: &str, value: T) {
        lock(&self.0).insert(run_id.to_owned(), (chat_id.to_owned(), workspace_id.to_owned(), value));
    }

    fn get(&self, run_id: &str, chat_id: &str, workspace_id: &str) -> Option<T> {
        let guard = lock(&self.0);
        let (c, w, v) = guard.get(run_id)?;
        (c == chat_id && w == workspace_id).then(|| v.clone())
    }

    fn forget_chat(&self, chat_id: &str) {
        lock(&self.0).retain(|_, (c, _, _)| c != chat_id);
    }
}

fn default_stream_for_dirs(
    agent_dir: &Path,
    config_dir: Option<&Path>,
    home_dir: &Path,
    clock: Arc<dyn Clock>,
) -> (Arc<dyn StreamFn>, ProviderBook) {
    let portable = config_dir.map(Path::to_path_buf).unwrap_or_else(|| home_dir.join(".aiden"));
    let roots = ConfigRoots { portable, user_data: agent_dir.to_path_buf(), home: home_dir.to_path_buf() };
    let stores = Arc::new(PortableConfigStores::new(roots, StoreHooks::default()));
    let providers = ProviderBook::new(stores);
    let runtime = PiRuntime::new(clock, providers.clone());
    (Arc::new(runtime) as Arc<dyn StreamFn>, providers)
}

/// Production Electron-free background subagent host for `aiden serve`
/// (`createCliBackgroundSubagents` in `packages/cli/src/background-subagents.ts`).
pub struct CliBackgroundSubagents {
    agent_dir: PathBuf,
    home_dir: PathBuf,
    store: Arc<SubagentRunStoreDispatcher>,
    transcript_store: Arc<SubagentTranscriptStore>,
    lifecycle: Option<Arc<BackgroundSubagentLifecycleV2>>,
    coordinator: Option<Arc<BackgroundSubagentCoordinatorV2>>,
    pending_launches: Arc<Mutex<HashMap<String, LaunchMeta>>>,
    active_run_chats: Arc<Mutex<HashMap<String, String>>>,
    output_schemas: ScopedRunMap<serde_json::Value>,
    acceptance_specs: ScopedRunMap<SubagentAcceptanceSpec>,
    pub worktree_manager: Arc<SubagentWorktreeManager>,
    pub notices: Option<Arc<BackgroundSubagentNotices>>,
    pub escalation_registry: Arc<CliEscalationRegistry>,
    pub agents_service: Arc<SubagentAgentsService>,
    pub watchdog_service: Arc<SubagentWatchdogService>,
    pub memory_store: Arc<AgentMemoryStore>,
    pub refinement_store: Arc<SubagentRefinementStore>,
    pub memory_refinements_service: Arc<CliMemoryRefinementsService>,
    pub workflow_trust_store: Arc<WorkflowResourceTrustStore>,
    pub workflow_process_registry: Arc<WorkflowProcessRegistry>,
    workspaces: Vec<DiscoverWorkspace>,
    escalation_listeners: Arc<Mutex<Vec<CliEscalationChangedFn>>>,
    init_once: OnceCell<()>,
}

impl CliBackgroundSubagents {
    /// Creates a new headless background subagents service rooted at `agent_dir`.
    pub fn new(agent_dir: PathBuf, options: CliBackgroundSubagentsOptions) -> Result<Self, String> {
        ensure_private_dir(&agent_dir)?;
        let now: Arc<dyn Fn() -> i64 + Send + Sync> =
            options.now.clone().unwrap_or_else(|| Arc::new(|| aiden_core::Clock::now_ms(&SystemClock::new())));

        // Eager additive protected roots (`subagent-forks`, `workflow-resources-trust.json`,
        // `watchdog-guidance-trust.json`, `subagent-memory`, `subagent-refinements`).
        let forks_root = subagent_forks_root_dir(&agent_dir);
        let mem_root = subagent_memory_root_dir(&agent_dir);
        let ref_root = subagent_refinements_root_dir(&agent_dir);
        aiden_tools::coding::add_protected_agent_config_roots(&[forks_root, mem_root, ref_root]);
        register_protected_workflow_trust_root(&agent_dir);

        let transcript_store = Arc::new(SubagentTranscriptStore::new(
            agent_dir.join(SUBAGENT_RUNS_V2_DIRECTORY),
            SubagentTranscriptStoreOptions { now: Some(Arc::clone(&now)), ..Default::default() },
        ));
        let transcript_store_for_del = Arc::clone(&transcript_store);
        let agent_dir_for_fork_del = agent_dir.clone();
        let store = Arc::new(
            create_production_subagent_run_store(ProductionSubagentRunStoreOptions {
                environment: options.environment.clone(),
                user_data_directory: agent_dir.clone(),
                storage_factory: options.storage_factory,
                now: Some(Arc::clone(&now)),
                delete_chat_transcripts: Some(Arc::new(move |chat_id: String| {
                    let ts = Arc::clone(&transcript_store_for_del);
                    Box::pin(async move { ts.delete_chat(&chat_id).await.map_err(SubagentRunStoreError) })
                })),
                delete_chat_fork_overflows: Some(Arc::new(move |chat_id: String| {
                    let dir = agent_dir_for_fork_del.clone();
                    Box::pin(async move { delete_chat_fork_overflows(&dir, &chat_id).map_err(SubagentRunStoreError) })
                })),
            })
            .map_err(|e| e.0)?,
        );

        let home_dir = options
            .home_dir
            .or_else(|| options.environment.get("HOME").map(PathBuf::from))
            .unwrap_or_else(|| agent_dir.clone());
        let agents_service = Arc::new(SubagentAgentsService::new(
            {
                let d = agent_dir.clone();
                move || d.clone()
            },
            {
                let h = home_dir.clone();
                move || h.clone()
            },
        ));
        let ws_for_watchdog: Vec<SubagentWatchdogWorkspaceRef> = options
            .workspaces
            .iter()
            .map(|w| SubagentWatchdogWorkspaceRef {
                id: w.workspace_id.clone().unwrap_or_default(),
                name: w.workspace_name.clone().unwrap_or_default(),
                folder_path: w.workspace_root.clone(),
            })
            .collect();
        let watchdog_service = Arc::new(SubagentWatchdogService::new(
            {
                let d = agent_dir.clone();
                Arc::new(move || d.clone())
            },
            Arc::new(move || ws_for_watchdog.clone()),
            Arc::new(|| true),
            Some(Arc::clone(&now)),
        ));
        let workflow_trust_store = Arc::new(WorkflowResourceTrustStore::new(
            {
                let d = agent_dir.clone();
                Arc::new(move || d.clone())
            },
            Some(Arc::clone(&now)),
        ));
        let memory_store = Arc::new(AgentMemoryStore::new(SubagentMemoryStoreOptions {
            profile_root: {
                let d = agent_dir.clone();
                Arc::new(move || d.clone())
            },
            is_enabled: Some(Arc::new(|| true)),
            env: options.environment.clone(),
        }));
        let refinement_store = Arc::new(SubagentRefinementStore::new(
            agent_dir.clone(),
            Arc::new(|| true),
            Arc::clone(&now),
            Arc::new(|| Uuid::new_v4().to_string()),
        ));
        let memory_refinements_service = Arc::new(CliMemoryRefinementsService {
            memory_store: Arc::clone(&memory_store),
            refinement_store: Arc::clone(&refinement_store),
            workspaces: options.workspaces.clone(),
        });

        // Git worktree manager over `<agent_dir>/subagent-worktrees` and `subagent-worktrees-meta`,
        // with capacity checks enabled (`check_capacity: true`) and real worktree setup hooks!
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let platform = if cfg!(target_os = "macos") { ExecPlatform::Darwin } else { ExecPlatform::Linux };
        let git_path = options
            .environment
            .get("PATH")
            .cloned()
            .unwrap_or_else(|| "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".to_owned());
        let mut git_env_map = options.environment.clone();
        git_env_map.entry("PATH".to_owned()).or_insert_with(|| git_path.clone());
        let git = Arc::new(aiden_worktrees::git_remover::with_native_remover(GitService::new(GitServiceOptions {
            git_binary: None,
            max_buffer_bytes: None,
            read_timeout_ms: None,
            env: EnvSnapshot::from_pairs(git_env_map),
            platform,
            clock: Arc::clone(&clock),
            resolver: Arc::new(GitExecutableResolver::system(Arc::clone(&clock))),
        })));
        let hooks_dir = agent_dir.join("hooks");
        let hook_service = HookService::new(HookServiceDeps::new(hooks_dir, home_dir.clone()));
        let mut wt_deps = SubagentWorktreeManagerDeps::new(
            git,
            agent_dir.join("subagent-worktrees"),
            agent_dir.join("subagent-worktrees-meta"),
            Arc::clone(&now),
            Some(git_path),
        );
        wt_deps.check_capacity = true;
        let hook_workspaces = options.workspaces.clone();
        let hook_agent_dir = agent_dir.clone();
        let hook_notice_sink = options.on_worktree_hook_notice.clone();
        wt_deps.run_worktree_setup_hooks = Some(Arc::new(move |source_folder, source_root, worktree_path, branch| {
            let service = hook_service.clone();
            let source_canon = fs::canonicalize(source_folder).ok();
            let workspace_id = hook_workspaces
                .iter()
                .find(|w| {
                    w.workspace_root == source_folder
                        || source_canon
                            .as_ref()
                            .is_some_and(|sc| fs::canonicalize(&w.workspace_root).ok().as_ref() == Some(sc))
                })
                .and_then(|w| w.workspace_id.clone())
                .or_else(|| {
                    load_cli_workspaces(&hook_agent_dir).ok().and_then(|records| {
                        records
                            .into_iter()
                            .find(|r| {
                                Path::new(&r.folder_path) == source_folder
                                    || source_canon
                                        .as_ref()
                                        .is_some_and(|sc| fs::canonicalize(&r.folder_path).ok().as_ref() == Some(sc))
                            })
                            .map(|r| r.id)
                    })
                })
                .unwrap_or_default();
            let input = WorktreeSetupHookInput {
                source_folder_path: source_folder.to_string_lossy().into_owned(),
                source_root: source_root.to_string_lossy().into_owned(),
                worktree_path: worktree_path.to_string_lossy().into_owned(),
                workspace_path: source_folder.to_string_lossy().into_owned(),
                workspace_id,
                branch: branch.to_owned(),
            };
            let result = tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(async move {
                    drop(service.load().await);
                    let svc = service.clone();
                    let dispatcher: Arc<dyn Fn() -> Arc<dyn aiden_hooks::HookDispatcher> + Send + Sync> =
                        Arc::new(move || {
                            Arc::new(aiden_chat_orchestration::service::ServiceDispatcher(svc.clone()))
                                as Arc<dyn aiden_hooks::HookDispatcher>
                        });
                    run_worktree_setup_hooks_with_result(&input, dispatcher).await
                })
            });
            for notice in &aiden_hooks::hook_lines_for_log(&result.notices) {
                if let Some(sink) = &hook_notice_sink {
                    sink(notice);
                } else {
                    eprintln!("aiden: hooks: {notice}");
                }
            }
            Ok(())
        }));
        let worktree_manager = Arc::new(SubagentWorktreeManager::new(wt_deps));

        let escalation_listeners: Arc<Mutex<Vec<CliEscalationChangedFn>>> = Arc::new(Mutex::new(Vec::new()));
        if let Some(cb) = options.on_escalation_changed {
            lock(&escalation_listeners).push(cb);
        }
        let notices_cell: Arc<Mutex<Option<Arc<BackgroundSubagentNotices>>>> = Arc::new(Mutex::new(None));
        let raw_escalation_registry = Arc::new(SubagentEscalationRegistryV2::new(Some(Arc::clone(&now)), None));
        let escalation_registry = Arc::new(CliEscalationRegistry::new(
            Arc::clone(&raw_escalation_registry),
            Arc::clone(&escalation_listeners),
            options.on_escalation_raised,
            options.on_escalation_settled,
            Arc::clone(&notices_cell),
            Arc::clone(&now),
        ));

        let pending_launches = Arc::new(Mutex::new(HashMap::new()));
        let active_run_chats: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
        let env_for_defaults = options.environment.clone();
        let config_dir_for_defaults = options.config_dir.clone();
        let custom_stream_fn = options.stream_fn.clone();
        let (lifecycle, coordinator, notices) = if store.selection() == SubagentRunStoreSelection::V2 {
            let v2_store = store.v2_store().cloned().ok_or_else(|| "V2 subagent store unavailable.".to_owned())?;
            let adapter = Arc::new(RunStoreV2BackgroundAdapter(Arc::clone(&v2_store)));
            struct FnClock(Arc<dyn Fn() -> i64 + Send + Sync>);
            impl Clock for FnClock {
                fn now_ms(&self) -> i64 {
                    (self.0)()
                }
                fn monotonic(&self) -> Duration {
                    Duration::from_millis((self.0)().max(0) as u64)
                }
            }
            let lifecycle = Arc::new(BackgroundSubagentLifecycleV2::new(
                adapter,
                aiden_subagents::background_runtime::BackgroundLifecycleHooks::default(),
                Some(Arc::new(FnClock(Arc::clone(&now)))),
            ));
            let coord_cell: Arc<Mutex<Option<Arc<BackgroundSubagentCoordinatorV2>>>> = Arc::new(Mutex::new(None));

            let has_custom_run_child = options.run_child.is_some();
            let run_child: CliBackgroundChildFn = options.run_child.unwrap_or_else(|| {
                default_cli_background_child_runner(
                    agent_dir.clone(),
                    config_dir_for_defaults.clone(),
                    home_dir.clone(),
                    Arc::clone(&now),
                    Arc::clone(&escalation_registry),
                    env_for_defaults.clone(),
                    custom_stream_fn.clone(),
                )
            });
            let run_acceptance_reviewer = if let Some(custom) = options.run_acceptance_reviewer {
                Some(custom)
            } else if !has_custom_run_child || custom_stream_fn.is_some() {
                Some(default_cli_acceptance_reviewer(
                    agent_dir.clone(),
                    config_dir_for_defaults,
                    home_dir.clone(),
                    env_for_defaults,
                    custom_stream_fn,
                ))
            } else {
                None
            };

            let driver = Arc::new(CliBackgroundDriver {
                run_child,
                run_acceptance_reviewer,
                store_v2: Some(Arc::clone(&v2_store)),
                lifecycle: Arc::clone(&lifecycle),
                coordinator: Arc::clone(&coord_cell),
                transcript_store: Arc::clone(&transcript_store),
                pending_launches: Arc::clone(&pending_launches),
                cancellations: Arc::new(Mutex::new(HashMap::new())),
                steers: Arc::new(Mutex::new(HashMap::new())),
                active_run_chats: Arc::clone(&active_run_chats),
                on_terminal: options.on_terminal,
                on_snapshot: options.on_snapshot,
                notices: Arc::clone(&notices_cell),
            });
            let coordinator = Arc::new(BackgroundSubagentCoordinatorV2::with_escalation_registry(
                Arc::clone(&lifecycle),
                driver,
                Arc::clone(&raw_escalation_registry),
            ));
            *lock(&coord_cell) = Some(Arc::clone(&coordinator));
            let notices = options.notice_poster.map(|poster| {
                let n = Arc::new(BackgroundSubagentNotices::new(Arc::clone(&lifecycle), poster));
                *lock(&notices_cell) = Some(Arc::clone(&n));
                n
            });
            (Some(lifecycle), Some(coordinator), notices)
        } else {
            (None, None, None)
        };

        Ok(Self {
            agent_dir,
            home_dir,
            store,
            transcript_store,
            lifecycle,
            coordinator,
            pending_launches,
            active_run_chats,
            output_schemas: ScopedRunMap::new(),
            acceptance_specs: ScopedRunMap::new(),
            worktree_manager,
            notices,
            escalation_registry,
            agents_service,
            watchdog_service,
            memory_store,
            refinement_store,
            memory_refinements_service,
            workflow_trust_store,
            workflow_process_registry: Arc::new(WorkflowProcessRegistry::new()),
            workspaces: options.workspaces,
            escalation_listeners,
            init_once: OnceCell::new(),
        })
    }

    pub fn selection(&self) -> SubagentRunStoreSelection {
        self.store.selection()
    }

    pub fn is_available(&self) -> bool {
        self.coordinator.is_some()
    }

    pub fn v2_store(&self) -> Option<Arc<SubagentRunStoreV2>> {
        self.store.v2_store().cloned()
    }

    pub fn transcript_store(&self) -> &Arc<SubagentTranscriptStore> {
        &self.transcript_store
    }

    /// Initializes the store, reconciles startup runs, and recovers undelivered notices.
    /// Concurrent callers share one single initialization (`tokio::sync::OnceCell`).
    pub async fn initialize(&self) -> Result<(), String> {
        self.init_once
            .get_or_try_init(|| async {
                self.store.initialize().await.map_err(|e| e.0)?;
                if let Some(coord) = &self.coordinator {
                    let _ = coord.reconcile_startup().await?;
                }
                if let Some(notices) = &self.notices {
                    drop(notices.recover_undelivered().await);
                }
                Ok::<(), String>(())
            })
            .await
            .copied()
    }

    /// Approves a custom subagent through the service's registered workspace list (matching TS
    /// `service.approve({ source, workspaceId, relativePath, expectedDigest })`).
    pub fn approve_custom_agent(
        &self,
        source: CustomAgentSource,
        workspace_id: Option<&str>,
        relative_path: &str,
        expected_digest: &str,
    ) -> Result<(), String> {
        let ws_root = match source {
            CustomAgentSource::Project => {
                let id =
                    workspace_id.ok_or_else(|| "Project custom agent approval requires workspaceId.".to_owned())?;
                let ws = self
                    .workspaces
                    .iter()
                    .find(|w| w.workspace_id.as_deref() == Some(id))
                    .ok_or_else(|| format!("Workspace '{id}' not found."))?;
                Some(ws.workspace_root.as_path())
            }
            CustomAgentSource::User => None,
            CustomAgentSource::Builtin => {
                return Err("Built-in agents do not require on-disk approval.".to_owned());
            }
        };
        approve_custom_subagent_on_disk(
            source,
            &self.home_dir,
            ws_root,
            relative_path,
            expected_digest,
            &self.agents_service.trust_store,
        )
        .map(|_| ())
    }

    pub async fn launch(&self, input: CliBackgroundLaunchInput) -> Result<BackgroundAcceptanceReceipt, String> {
        self.initialize().await?;
        let Some(coord) = &self.coordinator else {
            return Err("Background subagents are unavailable (V2 disabled).".to_owned());
        };
        let run_id = input.authority.run_id.clone();
        if let Some(schema) = &input.output_schema {
            self.output_schemas.insert(
                &run_id,
                &input.authority.chat_id,
                &input.authority.workspace_id,
                schema.clone(),
            );
        }
        if let Some(spec) = &input.acceptance {
            self.acceptance_specs.insert(
                &run_id,
                &input.authority.chat_id,
                &input.authority.workspace_id,
                spec.clone(),
            );
        }
        lock(&self.pending_launches).insert(
            run_id.clone(),
            LaunchMeta {
                output_schema: input.output_schema,
                acceptance: input.acceptance,
                workspace_root: input.workspace_root,
                provider_id: input.snapshot.provider_id.clone(),
                model_id: input.snapshot.model_id.clone(),
            },
        );
        let accept = AcceptBackgroundRunInput {
            authority: input.authority,
            snapshot: input.snapshot,
            task: input.task,
            group_id: input.group_id,
            resumed_from_run_id: None,
        };
        let meta = BackgroundManifestMetadata {
            output_schema_digest: input.output_schema_digest,
            acceptance_policy_digest: input.acceptance_policy_digest,
            ..BackgroundManifestMetadata::default()
        };
        match coord.launch_with_manifest(accept, meta).await {
            Ok(receipt) => Ok(receipt),
            Err(err) => {
                lock(&self.pending_launches).remove(&run_id);
                Err(err)
            }
        }
    }

    pub async fn list_by_chat(&self, chat_id: &str) -> Result<Vec<SubagentRunSnapshotV2>, String> {
        self.initialize().await?;
        let Some(lifecycle) = &self.lifecycle else {
            return Ok(Vec::new());
        };
        let runs = lifecycle.list().await?;
        Ok(runs.into_iter().filter(|r| r.snapshot.chat_id == chat_id).map(|r| r.snapshot).collect())
    }

    pub async fn manage_for_chat(
        &self,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
        action: BackgroundManagementAction,
        instruction: Option<String>,
    ) -> Result<BackgroundSubagentRunV2, String> {
        self.initialize().await?;
        let Some(coord) = &self.coordinator else {
            return Err("Background subagents are unavailable.".to_owned());
        };
        let existing =
            self.get_run(run_id).await?.ok_or_else(|| "Subagent control authority does not match.".to_owned())?;
        if existing.manifest.authority.chat_id != chat_id || existing.manifest.authority.workspace_id != workspace_id {
            return Err("Subagent control authority does not match.".to_owned());
        }
        let req = BackgroundManagementRequest {
            action,
            run_id: run_id.to_owned(),
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            owner_document_id: None,
            authority_revision: existing.manifest.authority.authority_revision,
            expected_revision: existing.snapshot.revision,
            timeout_ms: None,
            instruction,
        };
        coord.manage(&req).await
    }

    pub async fn get_run(&self, run_id: &str) -> Result<Option<BackgroundSubagentRunV2>, String> {
        self.initialize().await?;
        let Some(lifecycle) = &self.lifecycle else {
            return Ok(None);
        };
        lifecycle.get(run_id).await
    }

    pub async fn mark_notice_delivered(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
    ) -> Result<(bool, BackgroundSubagentRunV2), String> {
        self.initialize().await?;
        let Some(lifecycle) = &self.lifecycle else {
            return Err("Background subagents are unavailable.".to_owned());
        };
        let Some(existing) = lifecycle.get(run_id).await? else {
            return Err("Background subagent run not found.".to_owned());
        };
        if existing.manifest.authority.chat_id != chat_id || existing.manifest.authority.workspace_id != workspace_id {
            return Err("Subagent control authority does not match.".to_owned());
        }
        if existing.notice_delivered == Some(true) {
            return Ok((false, existing));
        }
        let req = BackgroundManagementRequest {
            action: BackgroundManagementAction::Status,
            run_id: run_id.to_owned(),
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            owner_document_id: None,
            authority_revision: existing.manifest.authority.authority_revision,
            expected_revision: existing.snapshot.revision,
            timeout_ms: None,
            instruction: None,
        };
        lifecycle.mark_notice_delivered(&req).await
    }

    pub async fn has_active_runs_for_chat(&self, chat_id: &str) -> bool {
        let Some(coord) = &self.coordinator else {
            return false;
        };
        coord.has_active_runs_for_chat(chat_id).await
    }

    /// Synchronous active-run check for `DaemonChats::is_chat_busy`.
    pub fn has_active_runs_for_chat_sync(&self, chat_id: &str) -> bool {
        lock(&self.active_run_chats).values().any(|cid| cid == chat_id)
    }

    /// Quiets wake notices for `chat_id` after a user stop (`backgroundSubagents.quietChat`).
    pub async fn quiet_chat(&self, chat_id: &str) {
        if let Some(notices) = &self.notices {
            notices.quiet_chat(chat_id).await;
        }
    }

    /// Resumes wake notices for `chat_id` when a new user turn starts (`backgroundSubagents.resumeChat`).
    pub async fn resume_chat(&self, chat_id: &str) {
        if let Some(notices) = &self.notices {
            notices.resume_chat(chat_id).await;
        }
    }

    /// Cancels all active background runs and escalations for `chat_id` (`backgroundSubagents.cancelChat`).
    pub async fn cancel_chat(&self, chat_id: &str) -> Result<usize, String> {
        self.escalation_registry.cancel_chat(chat_id, "Chat deleted.");
        if let Some(notices) = &self.notices {
            notices.chat_deleted(chat_id).await;
        }
        let cancelled = if let Some(coord) = &self.coordinator { coord.chat_deleted(chat_id).await? } else { 0 };
        lock(&self.active_run_chats).retain(|_, cid| cid != chat_id);
        Ok(cancelled)
    }

    pub async fn workspace_revoked(&self, workspace_id: &str) -> Result<usize, String> {
        let Some(coord) = &self.coordinator else {
            return Ok(0);
        };
        coord.workspace_revoked(workspace_id).await
    }

    pub async fn discard_worktree(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
        confirmed: bool,
    ) -> Result<SubagentWorktreeSummary, String> {
        if let Some(lifecycle) = &self.lifecycle
            && lifecycle.get(run_id).await?.is_some()
        {
            let (_, summary) = discard_background_worktree(
                lifecycle,
                self.worktree_manager.as_ref(),
                &BackgroundWorktreeScope { chat_id: chat_id.to_owned(), workspace_id: workspace_id.to_owned() },
                run_id,
                confirmed,
            )
            .await?;
            return Ok(summary);
        }
        self.worktree_manager.discard_worktree(run_id, chat_id, workspace_id, confirmed).await
    }

    pub fn list_pending_escalations(&self, chat_id: &str) -> Vec<SubagentPendingEscalationView> {
        self.escalation_registry.list_pending_for_chat(chat_id)
    }

    pub fn answer_escalation(
        &self,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
        escalation_id: &str,
        reply: &str,
    ) -> bool {
        self.escalation_registry.answer_human(chat_id, workspace_id, run_id, escalation_id, reply).is_ok()
    }

    pub fn on_escalation_changed(&self, listener: CliEscalationChangedFn) {
        lock(&self.escalation_listeners).push(listener);
    }

    pub fn get_output_schema_for_run(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
    ) -> Option<serde_json::Value> {
        self.output_schemas.get(run_id, chat_id, workspace_id)
    }

    pub fn get_acceptance_spec_for_run(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
    ) -> Option<SubagentAcceptanceSpec> {
        self.acceptance_specs.get(run_id, chat_id, workspace_id)
    }

    pub async fn get_acceptance_record(&self, run_id: &str) -> Result<Option<SubagentAcceptanceRecordV2>, String> {
        self.initialize().await?;
        let Some(v2) = self.store.v2_store() else {
            return Ok(None);
        };
        v2.get_acceptance_record(run_id).await.map_err(|e| e.0)
    }

    pub async fn list_acceptance_records_by_chat(
        &self,
        chat_id: &str,
    ) -> Result<Vec<SubagentAcceptanceRecordV2>, String> {
        self.initialize().await?;
        let Some(v2) = self.store.v2_store() else {
            return Ok(Vec::new());
        };
        v2.list_acceptance_records_by_chat(chat_id).await.map_err(|e| e.0)
    }

    pub async fn upsert_workflow_run(
        &self,
        record: WorkflowRunRecordV2,
    ) -> Result<Option<WorkflowRunRecordV2>, String> {
        self.initialize().await?;
        let Some(v2) = self.store.v2_store() else {
            return Ok(None);
        };
        let raw = serde_json::to_value(&record).map_err(|e| e.to_string())?;
        let stored: aiden_subagents::run_store_v2::WorkflowRunRecordV2 =
            serde_json::from_value(raw).map_err(|e| e.to_string())?;
        let saved = v2.upsert_workflow_run(stored).await.map_err(|e| e.0)?;
        let val = serde_json::to_value(&saved).map_err(|e| e.to_string())?;
        Ok(serde_json::from_value(val).ok())
    }

    pub async fn get_workflow_run(&self, workflow_id: &str) -> Result<Option<WorkflowRunRecordV2>, String> {
        self.initialize().await?;
        let Some(v2) = self.store.v2_store() else {
            return Ok(None);
        };
        let loaded = v2.get_workflow_run(workflow_id).await.map_err(|e| e.0)?;
        Ok(loaded.and_then(|rec| serde_json::to_value(&rec).ok().and_then(|v| serde_json::from_value(v).ok())))
    }

    pub async fn prepare_workflow_resume(
        &self,
        mut input: PrepareWorkflowResumeInput,
    ) -> Result<PreparedWorkflowResumeV2, String> {
        self.initialize().await?;
        let Some(v2) = self.store.v2_store() else {
            return Err("V2 workflow store unavailable.".to_owned());
        };
        input.store = Arc::new(RunStoreV2WorkflowResumeAdapter::new(Arc::clone(v2), Some(self.agent_dir.clone())));
        prepare_workflow_resume_v2(input).await.map_err(|e| e.to_string())
    }

    /// Runs a declarative workflow pipeline, defaulting `worktree_manager` to this host's
    /// [`SubagentWorktreeManager`] so write lanes get isolated Git worktrees by default.
    pub async fn run_workflow_pipeline(
        &self,
        mut input: WorkflowLanesExecutorInput,
    ) -> WorkflowPipelineExecutionResult {
        if input.worktree_manager.is_none() {
            let ws_id = self
                .workspaces
                .iter()
                .find(|w| w.workspace_root == input.workspace_root)
                .and_then(|w| w.workspace_id.as_deref())
                .unwrap_or(&input.chat_id);
            input.worktree_manager = Some(self.worktree_manager.for_workspace(ws_id));
        }
        execute_workflow_lanes(input).await
    }

    pub fn validate_workflow_script(
        &self,
        request: &WorkflowScriptRequest,
        workspace_root: Option<&Path>,
        host_shell_available: Option<bool>,
    ) -> WorkflowDryValidationResult {
        let root_buf = workspace_root.map(Path::to_path_buf);
        validate_workflow_script_request(
            request,
            root_buf.as_ref(),
            Some(self.workflow_trust_store.as_ref()),
            host_shell_available,
        )
    }

    pub async fn run_workflow_script(
        &self,
        mut input: ExecuteWorkflowScriptInput,
    ) -> Result<WorkflowScriptExecutionResult, String> {
        if input.trust_store.is_none() {
            input.trust_store = Some(Arc::clone(&self.workflow_trust_store));
        }
        execute_workflow_script(input).await.map_err(|e| e.to_string())
    }

    #[allow(clippy::too_many_arguments, reason = "matches TS resolveAgentProfileContext seam")]
    pub fn resolve_agent_profile_context(
        &self,
        chat_id: &str,
        canonical_workspace_root: Option<&Path>,
        agent_name: &str,
        source: SubagentAgentProfileSource,
        custom_agent_memory_enabled: bool,
        workspace_write_authorized: bool,
        depth: u32,
    ) -> Option<SubagentAgentProfileRuntimeContext> {
        // Fail closed for project agents when workspace root is missing/not registered.
        let workspace_exists = canonical_workspace_root.is_some_and(|root| {
            let root_canon = fs::canonicalize(root).ok();
            self.workspaces.iter().any(|w| {
                let w_canon = fs::canonicalize(&w.workspace_root).ok();
                w_canon.is_some() && w_canon == root_canon
            })
        });
        if source == SubagentAgentProfileSource::Project && !workspace_exists {
            return None;
        }
        let device_key = prompt_section_device_key(&self.agent_dir);
        resolve_subagent_agent_profile_runtime_context(&ResolveSubagentAgentProfileRuntimeInput {
            memory_store: &self.memory_store,
            refinement_store: &self.refinement_store,
            device_key: &device_key,
            chat_id,
            canonical_workspace_root,
            agent_name,
            source,
            custom_agent_memory_enabled,
            workspace_write_authorized,
            depth,
            memory_enabled: true,
            refinements_enabled: true,
        })
    }

    /// Purges all background runs, escalations, worktrees, transcripts, and fork overflows for
    /// `chat_id`, propagating any cleanup error instead of dropping it.
    pub async fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        self.initialize().await?;
        let mut errors: Vec<String> = Vec::new();
        self.escalation_registry.cancel_chat(chat_id, "Chat deleted.");
        if let Some(notices) = &self.notices {
            notices.chat_deleted(chat_id).await;
        }
        if let Some(coord) = &self.coordinator
            && let Err(err) = coord.chat_deleted(chat_id).await
        {
            errors.push(format!("coordinator cleanup: {err}"));
        }
        lock(&self.active_run_chats).retain(|_, cid| cid != chat_id);
        self.output_schemas.forget_chat(chat_id);
        self.acceptance_specs.forget_chat(chat_id);
        if let Err(err) = self.worktree_manager.tombstone_chat_worktrees(chat_id).await {
            errors.push(format!("worktree cleanup: {err}"));
        }
        if let Err(err) = delete_chat_fork_overflows(&self.agent_dir, chat_id) {
            errors.push(format!("fork overflow cleanup: {err}"));
        }
        if let Err(err) = self.store.delete_chat(chat_id).await {
            errors.push(format!("run store delete: {}", err.0));
        }
        if let Err(err) = self.store.complete_chat_deletion(chat_id).await {
            errors.push(format!("run store complete deletion: {}", err.0));
        }
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        Ok(())
    }

    /// Shuts down background runs within `grace_ms`, flushes stores, and reports any flush/close
    /// errors.
    pub async fn shutdown(&self, grace_ms: u64) -> Result<bool, String> {
        let settled = if let Some(coord) = &self.coordinator { coord.shutdown_bounded(grace_ms).await } else { true };
        let mut errors: Vec<String> = Vec::new();
        if let Err(err) = self.store.flush().await {
            errors.push(format!("subagent store flush failed: {}", err.0));
        }
        if let Err(err) = self.store.close().await {
            errors.push(format!("subagent store close failed: {}", err.0));
        }
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        Ok(settled)
    }
}

// -------------------------------------------------------------------------------------------------
// Real `run_cli_subagent`, default background runner, and default acceptance reviewer
// -------------------------------------------------------------------------------------------------

/// Response-model verification configuration for [`run_cli_subagent`].
#[derive(Debug, Clone, Default)]
pub struct CliSubagentModelVerifyOptions {
    pub enabled: bool,
    pub aliases: HashMap<String, Vec<String>>,
}

/// Execution budgets for [`run_cli_subagent`] (`DEFAULT_SUBAGENT_CHILD_*`).
#[derive(Debug, Clone)]
pub struct CliSubagentBudgets {
    pub deadline_ms: u64,
    pub max_events: usize,
    pub max_tool_calls: usize,
    pub max_turns: usize,
    pub max_output_chars: usize,
    pub max_protocol_chars: usize,
}

impl Default for CliSubagentBudgets {
    fn default() -> Self {
        Self {
            deadline_ms: 120_000,
            max_events: 10_000,
            max_tool_calls: 64,
            max_turns: 24,
            max_output_chars: 200_000,
            max_protocol_chars: 4 * 1024 * 1024,
        }
    }
}

/// Pausable deadline controller for `contact_supervisor` escalations (capped at
/// [`MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS`]).
#[derive(Clone)]
pub struct CliSubagentDeadlineController {
    paused: Arc<AtomicBool>,
    paused_at_ms: Arc<Mutex<Option<i64>>>,
    total_paused_ms: Arc<Mutex<i64>>,
    clock: Arc<dyn Clock>,
}

impl CliSubagentDeadlineController {
    fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            paused: Arc::new(AtomicBool::new(false)),
            paused_at_ms: Arc::new(Mutex::new(None)),
            total_paused_ms: Arc::new(Mutex::new(0)),
            clock,
        }
    }

    pub fn pause(&self) {
        if !self.paused.swap(true, Ordering::SeqCst) {
            *lock(&self.paused_at_ms) = Some(self.clock.now_ms());
        }
    }

    pub fn resume(&self) {
        if self.paused.swap(false, Ordering::SeqCst)
            && let Some(started) = lock(&self.paused_at_ms).take()
        {
            let elapsed = (self.clock.now_ms() - started).max(0);
            let mut total = lock(&self.total_paused_ms);
            *total = (*total + elapsed).min(MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS);
        }
    }

    fn effective_elapsed_ms(&self, started_at_ms: i64) -> i64 {
        let now = self.clock.now_ms();
        let raw_elapsed = (now - started_at_ms).max(0);
        let accumulated = *lock(&self.total_paused_ms);
        let current_pause = if self.paused.load(Ordering::SeqCst) {
            lock(&self.paused_at_ms).map_or(0, |s| (now - s).max(0))
        } else {
            0
        };
        let effective_pause = (accumulated + current_pause).min(MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS);
        (raw_elapsed - effective_pause).max(0)
    }

    /// Resolves once `effective_elapsed_ms(started_at_ms) >= deadline_ms`, honoring escalation pauses.
    async fn wait_for_deadline(&self, started_at_ms: i64, deadline_ms: u64) {
        loop {
            let elapsed = self.effective_elapsed_ms(started_at_ms);
            if elapsed >= deadline_ms as i64 {
                return;
            }
            let rem_ms = (deadline_ms as i64 - elapsed).max(1) as u64;
            let sleep_ms = if self.paused.load(Ordering::SeqCst) { rem_ms.min(50) } else { rem_ms };
            tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
        }
    }
}

/// Start payload sent to the subagent model runtime (also returned for parity inspection).
#[derive(Debug, Clone)]
pub struct CliSubagentStartPayload {
    pub provider: String,
    pub model: String,
    pub prompt: String,
    pub system_prompt: String,
}

/// Authority check invoked before every tool execution in [`run_cli_subagent`].
pub type CliSubagentBeforeToolFn =
    Arc<dyn Fn(&str, &str, &serde_json::Value) -> SubagentBoxFuture<'static, Result<(), String>> + Send + Sync>;

/// Input to [`run_cli_subagent`].
pub struct CliSubagentRunInput {
    pub agent_dir: PathBuf,
    pub config_dir: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub workspace_root: PathBuf,
    pub role: SubagentRole,
    pub label: String,
    pub task: String,
    pub runtime_provider_id: Option<String>,
    pub model_provider: String,
    pub model_id: String,
    pub context_mode: SubagentContextModeV2,
    pub initial_messages: Vec<Message>,
    pub workspace_read: bool,
    pub workspace_write: bool,
    pub shell: bool,
    pub permission: String,
    pub acceptance_attestation_required: bool,
    pub custom_agent: Option<SubagentCustomAgentPrompt>,
    pub output_schema: Option<serde_json::Value>,
    pub v2_authority: Option<SubagentAuthorityV2>,
    pub current_v2_authority: Option<Arc<dyn Fn() -> Option<SubagentAuthorityV2> + Send + Sync>>,
    pub memory_store: Option<Arc<AgentMemoryStore>>,
    pub memory_scope_key: Option<String>,
    pub memory_agent_name: Option<String>,
    pub response_model_verification: Option<CliSubagentModelVerifyOptions>,
    pub budgets: CliSubagentBudgets,
    pub tools: Vec<AssembledChildTool>,
    pub before_tool: Option<CliSubagentBeforeToolFn>,
    pub cancel: CancellationToken,
    pub steer_rx: Option<mpsc::UnboundedReceiver<String>>,
    pub safe_boundary: Option<SafeBoundaryFn>,
    pub transcript: Option<Arc<SubagentTranscriptRecorder>>,
    pub stream_fn: Option<Arc<dyn StreamFn>>,
    pub model_override: Option<Model>,
    pub env: HashMap<String, String>,
}

/// Output of [`run_cli_subagent`], including the assembled start payload.
#[derive(Debug, Clone)]
pub struct CliSubagentRunOutput {
    pub result: SubagentTaskResult,
    pub start_payload: CliSubagentStartPayload,
}

fn build_task_result(
    role: SubagentRole,
    label: String,
    status: SubagentTaskStatus,
    summary: String,
) -> SubagentTaskResult {
    SubagentTaskResult {
        role,
        label,
        status,
        summary,
        summary_truncated: None,
        warning: None,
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
    }
}

fn validate_tool_args_against_schema(schema: &serde_json::Value, args: &serde_json::Value) -> Result<(), String> {
    let Some(obj) = args.as_object() else {
        return Err("Tool arguments must be a JSON object.".to_owned());
    };
    if let Some(required) = schema.get("required").and_then(serde_json::Value::as_array) {
        for req in required {
            if let Some(key) = req.as_str()
                && !obj.contains_key(key)
            {
                return Err(format!("Missing required tool argument '{key}'."));
            }
        }
    }
    Ok(())
}

/// Executes a real CLI subagent turn loop against a real provider/model (`PiRuntime` / `StreamFn`),
/// enforcing:
/// - Budget validation (`deadline_ms`, `max_events`, `max_tool_calls`, `max_turns`, `max_output_chars`,
///   `max_protocol_chars` >= 1)
/// - `subagent_role_system_prompt` forwarding (`customAgent`, `acceptanceAttestationRequired`,
///   `structuredOutputRequired`, `permission`)
/// - `submit_result` structured output tool (collision check + `SubagentStructuredOutputCollector`)
/// - `agent_memory` tool (depth-1, write-authorized, collision check + live authority fence)
/// - Response model verification BEFORE any tool execution (blocking tools after `Error`/`Aborted`
///   or unverified frames; honoring `AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY=0`; using
///   `runtime_provider_id` fallback `model_provider` for alias lookup)
/// - `before_tool` authority revalidation, argument validation, 1 MiB tool-result transport cap, and
///   feeding real `ToolResultMessage` back to the next model turn
/// - Live steer injection between turns via `steer_rx`
/// - `SubagentTranscriptRecorder` recording
/// - `SubagentRunUsageSummaryV2` accumulation on verified turns (omitted on failed verification)
/// - Partial work projection + `SUBAGENT_PARTIAL_WORK_NOTE` on interruption/timeout
pub async fn run_cli_subagent(input: CliSubagentRunInput) -> CliSubagentRunOutput {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let deadline_ctrl = CliSubagentDeadlineController::new(Arc::clone(&clock));
    run_cli_subagent_with_deadline(input, deadline_ctrl).await
}

async fn run_cli_subagent_with_deadline(
    mut input: CliSubagentRunInput,
    deadline_ctrl: CliSubagentDeadlineController,
) -> CliSubagentRunOutput {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let started_at_ms = clock.now_ms();
    let limits = input.budgets.clone();

    // Build effective tools (including optional `submit_result` and `agent_memory`).
    let mut effective_tools = input.tools;
    let mut structured_collector: Option<Arc<Mutex<SubagentStructuredOutputCollector>>> = None;

    let fail_early = |msg: String, system_prompt: String| CliSubagentRunOutput {
        result: {
            let mut r = build_task_result(input.role, input.label.clone(), SubagentTaskStatus::Failed, String::new());
            r.warning = Some(msg);
            r
        },
        start_payload: CliSubagentStartPayload {
            provider: input.model_provider.clone(),
            model: input.model_id.clone(),
            prompt: input.task.clone(),
            system_prompt,
        },
    };

    if limits.deadline_ms == 0
        || limits.max_events == 0
        || limits.max_tool_calls == 0
        || limits.max_turns == 0
        || limits.max_output_chars == 0
        || limits.max_protocol_chars == 0
    {
        return fail_early("Invalid subagent execution budget.".to_owned(), String::new());
    }

    if let Some(schema) = &input.output_schema {
        if !subagent_structured_output_enabled(&input.env) {
            return fail_early("Subagent structured output (outputSchema) is unavailable.".to_owned(), String::new());
        }
        if effective_tools.iter().any(|t| t.name == SUBMIT_RESULT_TOOL_NAME) {
            return fail_early("Subagent submit_result tool name collision.".to_owned(), String::new());
        }
        let collector = match SubagentStructuredOutputCollector::new(schema) {
            Ok(c) => Arc::new(Mutex::new(c)),
            Err(err) => return fail_early(err, String::new()),
        };
        let col_for_tool = Arc::clone(&collector);
        effective_tools.push(AssembledChildTool {
            name: SUBMIT_RESULT_TOOL_NAME.to_owned(),
            label: "Submit Result".to_owned(),
            description: "Submit the final structured JSON result matching outputSchema.".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "required": ["result"],
                "properties": {
                    "result": schema
                }
            }),
            execute: Arc::new(move |_id, args| {
                let col = Arc::clone(&col_for_tool);
                Box::pin(async move {
                    let candidate = args.get("result").unwrap_or(&args);
                    let mut guard = lock(&col);
                    match guard.submit(candidate) {
                        Ok(_) => Ok(aiden_agent_core::AgentToolResult {
                            content: vec![Content::text("Structured result accepted.")],
                            details: Some(json!({ "ok": true })),
                            ..aiden_agent_core::AgentToolResult::default()
                        }),
                        Err(err) => Ok(aiden_agent_core::AgentToolResult {
                            content: vec![Content::text(format!("Structured result rejected: {err}"))],
                            details: Some(json!({ "ok": false, "error": err })),
                            ..aiden_agent_core::AgentToolResult::default()
                        }),
                    }
                })
            }),
        });
        structured_collector = Some(collector);
    }

    // Wire `agent_memory` tool when depth==1, no parent_run_id, workspace_write==true, and enabled.
    if let (Some(mem_store), Some(scope_key), Some(agent_name), Some(bound_auth)) = (
        input.memory_store.as_ref(),
        input.memory_scope_key.as_ref(),
        input.memory_agent_name.as_ref(),
        input.v2_authority.as_ref(),
    ) && subagent_agent_memory_enabled(&input.env)
        && bound_auth.depth == 1
        && bound_auth.parent_run_id.is_none()
        && bound_auth.capabilities.workspace_write
    {
        if effective_tools.iter().any(|t| t.name == AGENT_MEMORY_TOOL_NAME) {
            return fail_early("Subagent agent_memory tool name collision.".to_owned(), String::new());
        }
        let bound_clone = bound_auth.clone();
        let current_fn = input.current_v2_authority.clone();
        let cancel_for_mem = input.cancel.clone();
        let clock_for_mem = Arc::clone(&clock);
        let mem_tool = create_subagent_memory_tool(CreateSubagentMemoryToolOptions {
            scope_key: scope_key.clone(),
            agent_name: agent_name.clone(),
            store: (**mem_store).clone(),
            assert_current: Some(Arc::new(move || {
                if cancel_for_mem.is_cancelled() {
                    return Err("Subagent cancelled.".to_owned());
                }
                let live = current_fn.as_ref().and_then(|f| f());
                let Some(live) = live else {
                    return Err("Subagent authority is no longer current; agent_memory write aborted.".to_owned());
                };
                if live.grant_id != bound_clone.grant_id
                    || live.chat_id != bound_clone.chat_id
                    || live.workspace_id != bound_clone.workspace_id
                    || live.run_id != bound_clone.run_id
                    || live.authority_revision != bound_clone.authority_revision
                    || live.expires_at <= clock_for_mem.now_ms()
                {
                    return Err("Subagent authority is no longer current; agent_memory write aborted.".to_owned());
                }
                Ok(())
            })),
            is_reporting_turn: Some(Arc::new(|| false)),
            aborted: Some({
                let c = input.cancel.clone();
                Arc::new(move || c.is_cancelled())
            }),
        });
        effective_tools.push(mem_tool);
    }

    let system_prompt = subagent_role_system_prompt(
        input.role,
        &SubagentRolePromptAuthority {
            context_mode: input.context_mode,
            workspace_read: input.workspace_read,
            workspace_write: input.workspace_write,
            shell: input.shell,
            delegation: false,
            permission: Some(input.permission.clone()),
            structured_output_required: structured_collector.is_some(),
            acceptance_attestation_required: input.acceptance_attestation_required,
            custom_agent: input.custom_agent.clone(),
            agent_refinement: None,
            agent_memory_prompt: None,
            mcp_read: input.v2_authority.as_ref().is_some_and(|a| {
                a.capabilities
                    .mcp
                    .iter()
                    .any(|s| s.tools.iter().any(|t| matches!(t, SubagentMcpToolScopeV2::Read { .. })))
            }),
            mcp_mutation: input.v2_authority.as_ref().is_some_and(|a| {
                a.capabilities
                    .mcp
                    .iter()
                    .any(|s| s.tools.iter().any(|t| matches!(t, SubagentMcpToolScopeV2::Mutating { .. })))
            }),
        },
    );
    let start_payload = CliSubagentStartPayload {
        provider: input.model_provider.clone(),
        model: input.model_id.clone(),
        prompt: input.task.clone(),
        system_prompt: system_prompt.clone(),
    };

    let home = input.home_dir.clone().unwrap_or_else(|| input.agent_dir.clone());
    let (stream_fn, providers_book) = match input.stream_fn {
        Some(custom) => {
            let (_, book) =
                default_stream_for_dirs(&input.agent_dir, input.config_dir.as_deref(), &home, Arc::clone(&clock));
            (custom, book)
        }
        None => default_stream_for_dirs(&input.agent_dir, input.config_dir.as_deref(), &home, Arc::clone(&clock)),
    };

    let model = if let Some(m) = input.model_override {
        m
    } else if let Some(provider) = providers_book.get(&input.model_provider) {
        build_model(&provider, &input.model_id)
    } else if let Some(provider) = input.runtime_provider_id.as_deref().and_then(|pid| providers_book.get(pid)) {
        build_model(&provider, &input.model_id)
    } else {
        Model {
            id: input.model_id.clone(),
            name: input.model_id.clone(),
            api: "openai-completions".to_owned(),
            provider: input.model_provider.clone(),
            base_url: String::new(),
            reasoning: false,
            thinking_level_map: None,
            input: vec!["text".to_owned()],
            cost: aiden_pi_ai::ModelCost::default(),
            context_window: 128_000.0,
            max_tokens: 4_096.0,
            headers: None,
            compat: None,
            sampling_params: None,
            sampling_params_by_thinking_level: None,
            prompt_cache: None,
        }
    };

    let pi_tools: Vec<PiTool> = effective_tools
        .iter()
        .map(|t| PiTool {
            name: t.name.clone(),
            description: t.description.clone(),
            parameters: aj_from_sj(&t.parameters),
            constrained_sampling: None,
        })
        .collect();

    let mut messages: Vec<Message> = vec![Message::System(SystemMessage {
        content: MessageContent::Text(system_prompt),
        sections: None,
        tools_added: if pi_tools.is_empty() { None } else { Some(pi_tools) },
        tools_removed: None,
        timestamp: clock.now_ms() as f64,
    })];
    messages.extend(input.initial_messages);
    messages.push(Message::User(UserMessage {
        content: MessageContent::Text(input.task),
        timestamp: clock.now_ms() as f64,
    }));

    let verify_enabled_in_env = subagent_response_model_verify_enabled(&input.env);
    let should_verify = verify_enabled_in_env && input.response_model_verification.as_ref().is_none_or(|v| v.enabled);
    let expected_provider_id = input.runtime_provider_id.as_deref().unwrap_or(&input.model_provider);
    let aliases_ref = input.response_model_verification.as_ref().map(|v| &v.aliases);

    let mut verified_assistant_count: usize = 0;
    let mut accumulated_usage: Option<SubagentRunUsageSummaryV2> = None;
    let mut assistant_texts: Vec<String> = Vec::new();
    let mut streamed_text = String::new();
    let mut turns: usize = 0;
    let mut tool_calls: usize = 0;
    let mut events_count: usize = 0;
    let mut protocol_bytes: usize = 0;
    let mut verification_failure: Option<String> = None;
    let mut failure: Option<String> = None;
    let mut timed_out = false;
    let mut last_stop_reason: Option<StopReason> = None;

    loop {
        if input.cancel.is_cancelled() {
            failure = Some("Subagent cancelled.".to_owned());
            break;
        }
        let elapsed_ms = deadline_ctrl.effective_elapsed_ms(started_at_ms);
        if elapsed_ms >= limits.deadline_ms as i64 {
            timed_out = true;
            failure = Some("Subagent deadline elapsed.".to_owned());
            break;
        }

        // Drain any live steer instructions queued for this child before starting the next turn.
        if let Some(ref sb) = input.safe_boundary {
            sb().await;
        }
        if let Some(rx) = input.steer_rx.as_mut() {
            while let Ok(instruction) = rx.try_recv() {
                if !instruction.trim().is_empty() {
                    messages.push(Message::User(UserMessage {
                        content: MessageContent::Text(instruction),
                        timestamp: clock.now_ms() as f64,
                    }));
                }
            }
        }

        turns += 1;
        if turns > limits.max_turns {
            failure = Some("Subagent turn budget exhausted.".to_owned());
            break;
        }
        if !streamed_text.is_empty() && !streamed_text.ends_with('\n') {
            streamed_text.push('\n');
        }
        if let Some(rec) = &input.transcript {
            rec.observe(&SubagentObservedEvent::MessageStart);
        }

        let signal = CancelSignal::new();
        let cancel_bridge = {
            let c = input.cancel.clone();
            let s = signal.clone();
            tokio::spawn(async move {
                c.cancelled().await;
                s.cancel();
            })
        };

        let remaining_ms =
            (limits.deadline_ms as i64 - deadline_ctrl.effective_elapsed_ms(started_at_ms)).max(1) as u64;
        let stream_res = tokio::time::timeout(
            Duration::from_millis(remaining_ms),
            stream_fn.stream(StreamRequest {
                model: model.clone(),
                messages: messages.clone(),
                reasoning: None,
                session_id: Some(format!("subagent-cli:{turns}")),
                api_key: None,
                cache_retention: None,
                disable_continuation: true,
                tool_choice: None,
                signal: signal.clone(),
            }),
        )
        .await;

        let mut stream = match stream_res {
            Ok(Ok(s)) => s,
            Ok(Err(err)) => {
                cancel_bridge.abort();
                failure = Some(err.to_string());
                break;
            }
            Err(_) => {
                signal.cancel();
                cancel_bridge.abort();
                timed_out = true;
                failure = Some("Subagent deadline elapsed.".to_owned());
                break;
            }
        };

        let mut turn_assistant: Option<AssistantMessage> = None;
        loop {
            let rem_ms = (limits.deadline_ms as i64 - deadline_ctrl.effective_elapsed_ms(started_at_ms)).max(1) as u64;
            let next_ev = tokio::select! {
                () = input.cancel.cancelled() => {
                    signal.cancel();
                    failure = Some("Subagent cancelled.".to_owned());
                    break;
                }
                ev = tokio::time::timeout(Duration::from_millis(rem_ms), stream.next()) => {
                    match ev {
                        Ok(Some(e)) => e,
                        Ok(None) => break,
                        Err(_) => {
                            signal.cancel();
                            timed_out = true;
                            failure = Some("Subagent deadline elapsed.".to_owned());
                            break;
                        }
                    }
                }
            };
            events_count += 1;
            if events_count > limits.max_events {
                signal.cancel();
                failure = Some("Subagent protocol budget exhausted.".to_owned());
                break;
            }
            match next_ev {
                AssistantMessageEvent::TextDelta { delta, .. } => {
                    protocol_bytes += delta.len();
                    streamed_text.push_str(&delta);
                    if protocol_bytes > limits.max_protocol_chars {
                        signal.cancel();
                        failure = Some("Subagent protocol budget exhausted.".to_owned());
                        break;
                    }
                    if streamed_text.chars().count() > limits.max_output_chars {
                        signal.cancel();
                        failure = Some("Subagent output budget exhausted.".to_owned());
                        break;
                    }
                    if let Some(rec) = &input.transcript {
                        rec.observe(&SubagentObservedEvent::TextDelta(delta));
                    }
                }
                AssistantMessageEvent::ThinkingDelta { delta, .. }
                | AssistantMessageEvent::ToolcallDelta { delta, .. } => {
                    protocol_bytes += delta.len();
                    if protocol_bytes > limits.max_protocol_chars {
                        signal.cancel();
                        failure = Some("Subagent protocol budget exhausted.".to_owned());
                        break;
                    }
                }
                AssistantMessageEvent::Done { message, .. } => {
                    turn_assistant = Some(message);
                    break;
                }
                AssistantMessageEvent::Error { error, .. } => {
                    turn_assistant = Some(error);
                    break;
                }
                _ => {}
            }
        }
        cancel_bridge.abort();

        if failure.is_some() {
            break;
        }
        let Some(assistant) = turn_assistant else {
            failure = Some("The child model returned no successful final answer.".to_owned());
            break;
        };

        let is_terminal_err = matches!(assistant.stop_reason, StopReason::Error | StopReason::Aborted);
        if should_verify && !is_terminal_err {
            let observed = if assistant.model.trim().is_empty() { None } else { Some(assistant.model.as_str()) };
            match verify_subagent_response_model(expected_provider_id, &input.model_id, observed, aliases_ref) {
                SubagentResponseModelVerification::Ok => {
                    verified_assistant_count += 1;
                }
                SubagentResponseModelVerification::Failed { message, .. } => {
                    verification_failure = Some(message.clone());
                    failure = Some(message);
                    break;
                }
            }
        }

        // Accumulate verified usage (only after model verification passed!).
        let usage = &assistant.usage;
        if usage.input > 0.0
            || usage.output > 0.0
            || usage.cache_read > 0.0
            || usage.cache_write > 0.0
            || usage.cost.total > 0.0
        {
            let prev = accumulated_usage.take().unwrap_or(SubagentRunUsageSummaryV2 {
                input_tokens: 0,
                output_tokens: 0,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                total_tokens: 0,
                turns: 0,
                cost_usd: None,
            });
            let cost_delta = (usage.cost.total > 0.0).then_some(usage.cost.total);
            let cost = match (prev.cost_usd, cost_delta) {
                (Some(a), Some(b)) => Some(a + b),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            let input_tokens = prev.input_tokens.saturating_add(usage.input.max(0.0) as u64);
            let output_tokens = prev.output_tokens.saturating_add(usage.output.max(0.0) as u64);
            let cache_read_tokens = prev.cache_read_tokens.saturating_add(usage.cache_read.max(0.0) as u64);
            let cache_write_tokens = prev.cache_write_tokens.saturating_add(usage.cache_write.max(0.0) as u64);
            accumulated_usage = Some(SubagentRunUsageSummaryV2 {
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
                total_tokens: input_tokens
                    .saturating_add(output_tokens)
                    .saturating_add(cache_read_tokens)
                    .saturating_add(cache_write_tokens),
                turns: prev.turns.saturating_add(1),
                cost_usd: cost,
            });
        }

        let mut turn_text = String::new();
        let mut calls: Vec<ToolCall> = Vec::new();
        for block in &assistant.content {
            match block {
                Content::Text(tb) => {
                    if !tb.text.is_empty() {
                        if !turn_text.is_empty() {
                            turn_text.push('\n');
                        }
                        turn_text.push_str(&tb.text);
                    }
                }
                Content::ToolCall(tc) => calls.push(tc.clone()),
                _ => {}
            }
        }
        if !turn_text.is_empty() {
            assistant_texts.push(turn_text.clone());
        }
        if let Some(rec) = &input.transcript {
            rec.observe(&SubagentObservedEvent::MessageEnd { text: turn_text });
        }
        last_stop_reason = Some(assistant.stop_reason);
        messages.push(Message::Assistant(assistant));

        if calls.is_empty() {
            break;
        }

        // Execute tool calls, enforcing response-model verification, budgets, authority, argument
        // schema validation, 1 MiB transport budget, and feeding real ToolResultMessages back!
        for tc in calls {
            let latest_err = matches!(last_stop_reason, Some(StopReason::Error | StopReason::Aborted));
            if should_verify && (verified_assistant_count == 0 || last_stop_reason.is_none() || latest_err) {
                let msg = "Subagent response model verification failed: subagent attempted a tool call without a verified assistant response.".to_owned();
                verification_failure = Some(msg.clone());
                failure = Some(msg);
                break;
            }
            tool_calls += 1;
            if tool_calls > limits.max_tool_calls {
                failure = Some("Subagent tool budget exhausted.".to_owned());
                break;
            }
            if tc.id.is_empty() || tc.id.len() > 256 {
                failure = Some("Invalid child tool call identity.".to_owned());
                break;
            }

            let args_sj = sj_from_aj(&Value::Object(tc.arguments.clone()));
            let tool_opt = effective_tools.iter().find(|t| t.name == tc.name);
            let tool_outcome: Result<Vec<Content>, String> = match tool_opt {
                None => Err("Tool outside delegated capability profile.".to_owned()),
                Some(tool) => {
                    if let Err(err) = validate_tool_args_against_schema(&tool.parameters, &args_sj) {
                        Err(err)
                    } else {
                        if let Some(rec) = &input.transcript {
                            rec.observe(&SubagentObservedEvent::ToolExecutionStart {
                                tool_call_id: tc.id.clone(),
                                tool_name: tc.name.clone(),
                                args: args_sj.clone(),
                            });
                        }
                        let pre_check: Result<(), (bool, bool, String)> = if let Some(before) = &input.before_tool {
                            tokio::select! {
                                () = input.cancel.cancelled() => {
                                    Err((true, false, "Subagent cancelled before tool execution.".to_owned()))
                                }
                                () = deadline_ctrl.wait_for_deadline(started_at_ms, limits.deadline_ms) => {
                                    Err((false, true, "Subagent deadline elapsed.".to_owned()))
                                }
                                r = before(&tool.name, &tc.id, &args_sj) => r.map_err(|e| (false, false, e)),
                            }
                        } else if input.cancel.is_cancelled() {
                            Err((true, false, "Subagent cancelled before tool execution.".to_owned()))
                        } else if deadline_ctrl.effective_elapsed_ms(started_at_ms) >= limits.deadline_ms as i64 {
                            Err((false, true, "Subagent deadline elapsed.".to_owned()))
                        } else {
                            Ok(())
                        };
                        match pre_check {
                            Err((was_cancelled, was_timed_out, err)) => {
                                if let Some(rec) = &input.transcript {
                                    rec.observe(&SubagentObservedEvent::ToolExecutionEnd {
                                        tool_call_id: tc.id.clone(),
                                        is_error: true,
                                        line_changes: None,
                                    });
                                }
                                if was_timed_out {
                                    timed_out = true;
                                    failure = Some(err);
                                    break;
                                }
                                if was_cancelled {
                                    failure = Some(err);
                                    break;
                                }
                                Err(err)
                            }
                            Ok(()) => {
                                let exec_res: Result<aiden_agent_core::AgentToolResult, (bool, bool, String)> = tokio::select! {
                                    () = input.cancel.cancelled() => {
                                        Err((true, false, "Subagent cancelled.".to_owned()))
                                    }
                                    () = deadline_ctrl.wait_for_deadline(started_at_ms, limits.deadline_ms) => {
                                        Err((false, true, "Subagent deadline elapsed.".to_owned()))
                                    }
                                    r = tool.invoke(&tc.id, args_sj) => r.map_err(|e| (false, false, e)),
                                };
                                match exec_res {
                                    Ok(res) => {
                                        let serialized_len = serde_json::to_vec(&res.details).map_or(0, |v| v.len())
                                            + res
                                                .content
                                                .iter()
                                                .map(|c| match c {
                                                    Content::Text(tb) => tb.text.len(),
                                                    _ => 0,
                                                })
                                                .sum::<usize>();
                                        if serialized_len > 1024 * 1024 {
                                            if let Some(rec) = &input.transcript {
                                                rec.observe(&SubagentObservedEvent::ToolExecutionEnd {
                                                    tool_call_id: tc.id.clone(),
                                                    is_error: true,
                                                    line_changes: None,
                                                });
                                            }
                                            Err("The child tool result exceeds its transport budget.".to_owned())
                                        } else {
                                            if let Some(rec) = &input.transcript {
                                                let line_changes = res.details.as_ref().and_then(|d| {
                                                    let added = d
                                                        .get("addedLines")
                                                        .or_else(|| d.get("additions"))
                                                        .and_then(aiden_json::Value::as_f64);
                                                    let removed = d
                                                        .get("removedLines")
                                                        .or_else(|| d.get("deletions"))
                                                        .and_then(aiden_json::Value::as_f64);
                                                    match (added, removed) {
                                                        (Some(a), Some(r)) => {
                                                            Some((a.max(0.0) as u32, r.max(0.0) as u32))
                                                        }
                                                        _ => None,
                                                    }
                                                });
                                                rec.observe(&SubagentObservedEvent::ToolExecutionEnd {
                                                    tool_call_id: tc.id.clone(),
                                                    is_error: false,
                                                    line_changes,
                                                });
                                            }
                                            Ok(res.content)
                                        }
                                    }
                                    Err((was_cancelled, was_timed_out, err)) => {
                                        if let Some(rec) = &input.transcript {
                                            rec.observe(&SubagentObservedEvent::ToolExecutionEnd {
                                                tool_call_id: tc.id.clone(),
                                                is_error: true,
                                                line_changes: None,
                                            });
                                        }
                                        if was_timed_out {
                                            timed_out = true;
                                            failure = Some(err);
                                            break;
                                        }
                                        if was_cancelled {
                                            failure = Some(err);
                                            break;
                                        }
                                        Err(err)
                                    }
                                }
                            }
                        }
                    }
                }
            };

            let (content, is_error) = match tool_outcome {
                Ok(c) => (c, false),
                Err(err) => (vec![Content::text(err)], true),
            };
            messages.push(Message::ToolResult(ToolResultMessage {
                tool_call_id: tc.id,
                tool_name: tc.name,
                content,
                details: None,
                is_error,
                timestamp: clock.now_ms() as f64,
            }));
        }
        if failure.is_some() {
            break;
        }
    }

    if let Some(err_msg) = failure {
        let status = if verification_failure.is_some() {
            SubagentTaskStatus::Failed
        } else if input.cancel.is_cancelled() {
            SubagentTaskStatus::Interrupted
        } else if timed_out {
            SubagentTaskStatus::TimedOut
        } else {
            SubagentTaskStatus::Failed
        };
        let mut res = build_task_result(input.role, input.label, status, String::new());
        let base_warning = verification_failure.unwrap_or(err_msg);
        if status != SubagentTaskStatus::Failed && !streamed_text.trim().is_empty() {
            let partial = subagent_partial_work_notes(&[streamed_text.as_str()]);
            if !partial.trim().is_empty() {
                res.summary = partial;
                res.warning = Some(format!("{base_warning} {SUBAGENT_PARTIAL_WORK_NOTE}"));
            } else {
                res.warning = Some(base_warning);
            }
        } else {
            res.warning = Some(base_warning);
        }
        if let Some(col) = &structured_collector {
            let guard = lock(col);
            res.structured_output_status = Some(match guard.status() {
                SubagentStructuredOutputStatus::Validated => "valid".to_owned(),
                SubagentStructuredOutputStatus::Invalid => "invalid".to_owned(),
                SubagentStructuredOutputStatus::Rejected => "rejected".to_owned(),
                SubagentStructuredOutputStatus::Missing => "missing".to_owned(),
            });
            res.output_schema_digest = Some(guard.schema_digest().to_owned());
        }
        res.usage = accumulated_usage;
        return CliSubagentRunOutput { result: res, start_payload };
    }

    if matches!(last_stop_reason, None | Some(StopReason::Error | StopReason::Aborted | StopReason::Length)) {
        let mut res = build_task_result(input.role, input.label, SubagentTaskStatus::Failed, String::new());
        res.warning = Some("The child model returned no successful final answer.".to_owned());
        res.usage = accumulated_usage;
        return CliSubagentRunOutput { result: res, start_payload };
    }

    let raw_summary = assistant_texts.join("\n");
    if let Some(col) = &structured_collector {
        let guard = lock(col);
        let status_str = match guard.status() {
            SubagentStructuredOutputStatus::Validated => "valid",
            SubagentStructuredOutputStatus::Invalid => "invalid",
            SubagentStructuredOutputStatus::Rejected => "rejected",
            SubagentStructuredOutputStatus::Missing => "missing",
        };
        if guard.status() != SubagentStructuredOutputStatus::Validated {
            let schema_warning = if guard.status() == SubagentStructuredOutputStatus::Invalid {
                format!(
                    "The child did not submit a valid structured result matching outputSchema ({}).",
                    guard.last_error().unwrap_or("validation failed")
                )
            } else {
                "The child finished without calling submit_result to provide a valid structured result matching outputSchema.".to_owned()
            };
            let mut res = build_task_result(input.role, input.label, SubagentTaskStatus::Failed, String::new());
            if !raw_summary.trim().is_empty() {
                let partial = subagent_partial_work_notes(&[raw_summary.as_str()]);
                if !partial.trim().is_empty() {
                    res.summary = partial;
                    res.warning = Some(format!("{schema_warning} {SUBAGENT_PARTIAL_WORK_NOTE}"));
                } else {
                    res.warning = Some(schema_warning);
                }
            } else {
                res.warning = Some(schema_warning);
            }
            res.structured_output_status = Some(status_str.to_owned());
            res.output_schema_digest = Some(guard.schema_digest().to_owned());
            res.usage = accumulated_usage;
            return CliSubagentRunOutput { result: res, start_payload };
        }
        let trimmed = if raw_summary.trim().is_empty() { "Submitted structured result." } else { raw_summary.trim() };
        let projected = project_subagent_completed_summary(trimmed);
        let mut res = build_task_result(input.role, input.label, SubagentTaskStatus::Completed, projected.summary);
        if projected.summary_truncated {
            res.summary_truncated = Some(true);
        }
        res.structured_output = guard.value();
        res.structured_output_status = Some("valid".to_owned());
        res.output_schema_digest = Some(guard.schema_digest().to_owned());
        res.usage = accumulated_usage;
        return CliSubagentRunOutput { result: res, start_payload };
    }

    let projected = project_subagent_completed_summary(&raw_summary);
    let mut res = build_task_result(input.role, input.label, SubagentTaskStatus::Completed, projected.summary);
    if projected.summary_truncated {
        res.summary_truncated = Some(true);
    }
    res.usage = accumulated_usage;
    CliSubagentRunOutput { result: res, start_payload }
}

fn tool_specs_to_assembled_child_tools(specs: Vec<aiden_tools::seam::ToolSpec>) -> Vec<AssembledChildTool> {
    specs
        .into_iter()
        .map(|spec| {
            let params_sj = sj_from_aj(&spec.parameters);
            let exec = Arc::clone(&spec.execute);
            AssembledChildTool {
                name: spec.name,
                label: spec.label,
                description: spec.description,
                parameters: params_sj,
                execute: Arc::new(move |id, args| {
                    let exec = Arc::clone(&exec);
                    let id = id.to_owned();
                    let args_aj = aj_from_sj(&args);
                    Box::pin(async move {
                        let call = aiden_tools::seam::ToolCall::new(id, args_aj);
                        let out = tokio::task::spawn_blocking(move || (exec)(&call, None))
                            .await
                            .map_err(|e| e.to_string())?
                            .map_err(|e| e.to_string())?;
                        let content: Vec<Content> = out
                            .content
                            .into_iter()
                            .map(|aiden_tools::seam::ToolContent::Text(text)| Content::text(text))
                            .collect();
                        Ok(aiden_agent_core::AgentToolResult {
                            content,
                            details: Some(out.details),
                            ..aiden_agent_core::AgentToolResult::default()
                        })
                    })
                }),
            }
        })
        .collect()
}

/// Real default CLI background child runner (`defaultCliBackgroundChildRunner` in
/// `packages/cli/src/background-subagents.ts`):
/// - Enforces read-only depth-1 runs (`execution == Background`, `depth == 1`, no write/shell/web/mcp/delegation)
/// - Rechecks `assert_cli_background_tool_authority` up front and before every tool call
/// - Builds read-only workspace tools via `build_subagent_capability_tools` + `contact_supervisor`
/// - Executes real `run_cli_subagent` with live steer channel, transcript recording, and deadline pause/resume
fn default_cli_background_child_runner(
    agent_dir: PathBuf,
    config_dir: Option<PathBuf>,
    home_dir: PathBuf,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    escalation_registry: Arc<CliEscalationRegistry>,
    env: HashMap<String, String>,
    stream_fn: Option<Arc<dyn StreamFn>>,
) -> CliBackgroundChildFn {
    Arc::new(move |input: CliBackgroundChildInput| {
        let agent_dir = agent_dir.clone();
        let config_dir = config_dir.clone();
        let home_dir = home_dir.clone();
        let now = Arc::clone(&now);
        let escalation_registry = Arc::clone(&escalation_registry);
        let env = env.clone();
        let stream_fn = stream_fn.clone();
        Box::pin(async move {
            let authority = input.authority.clone();
            if authority.execution != SubagentExecutionModeV2::Background
                || authority.depth != 1
                || authority.parent_run_id.is_some()
                || authority.capabilities.workspace_write
                || authority.capabilities.shell
                || authority.capabilities.web
                || authority.capabilities.delegation
                || !authority.capabilities.mcp.is_empty()
            {
                return Err(
                    "Background subagent execution in aiden serve is restricted to read-only depth-1 runs.".to_owned()
                );
            }
            assert_cli_background_tool_authority(
                &authority,
                (input.current_authority)().as_ref(),
                || now(),
                input.cancel.is_cancelled(),
            )?;

            let ws_root =
                fs::canonicalize(&input.workspace_root).unwrap_or_else(|_| PathBuf::from(&input.workspace_root));
            let built = build_subagent_capability_tools(
                &ws_root,
                if authority.capabilities.workspace_read { input.permission.as_str() } else { "none" },
                &SubagentCapabilityRequest {
                    kind: "subagent".to_owned(),
                    role: input.role.as_str().to_owned(),
                    feature_policy: None,
                    inherited_ceiling: Some(vec![
                        "read_file".to_owned(),
                        "list_dir".to_owned(),
                        "glob".to_owned(),
                        "grep".to_owned(),
                    ]),
                },
            )?;
            let mut tools = tool_specs_to_assembled_child_tools(built.tools);

            let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
            let deadline_ctrl = CliSubagentDeadlineController::new(clock);
            if input.has_contact_supervisor {
                let esc_reg = Arc::clone(&escalation_registry);
                let run_id = input.run_id.clone();
                let chat_id = authority.chat_id.clone();
                let ws_id = authority.workspace_id.clone();
                let role = input.role;
                let label = input.label.clone();
                let dl = deadline_ctrl.clone();
                tools.push(AssembledChildTool {
                    name: CONTACT_SUPERVISOR_TOOL_NAME.to_owned(),
                    label: "Contact Supervisor".to_owned(),
                    description: "Send a progress update, request a decision, or ask the human an interview question."
                        .to_owned(),
                    parameters: serde_json::json!({
                        "type": "object",
                        "required": ["kind", "summary"],
                        "properties": {
                            "kind": { "type": "string", "enum": ["need_decision", "interview_request", "progress_update"] },
                            "summary": { "type": "string" },
                            "options": { "type": "array", "items": { "type": "string" } },
                            "blocking": { "type": "boolean" }
                        }
                    }),
                    execute: Arc::new(move |_id, args| {
                        let esc_reg = Arc::clone(&esc_reg);
                        let run_id = run_id.clone();
                        let chat_id = chat_id.clone();
                        let ws_id = ws_id.clone();
                        let label = label.clone();
                        let dl = dl.clone();
                        Box::pin(async move {
                            let parsed = parse_contact_supervisor_params(&args)?;
                            let blocking_kind = match parsed.kind {
                                SubagentEscalationKind::ProgressUpdate => {
                                    let count = esc_reg.record_progress_update(&run_id)?;
                                    return Ok(aiden_agent_core::AgentToolResult {
                                        content: vec![Content::text(format!("Progress update recorded ({count})."))],
                                        details: Some(json!({ "status": "recorded" })),
                                        ..aiden_agent_core::AgentToolResult::default()
                                    });
                                }
                                SubagentEscalationKind::NeedDecision => SubagentEscalationBlockingKind::NeedDecision,
                                SubagentEscalationKind::InterviewRequest => {
                                    SubagentEscalationBlockingKind::InterviewRequest
                                }
                            };
                            let opened = esc_reg
                                .open_blocking(OpenBlockingEscalationInput {
                                    run_id,
                                    chat_id,
                                    workspace_id: ws_id,
                                    role,
                                    label,
                                    execution: SubagentExecutionModeV2::Background,
                                    kind: blocking_kind,
                                    summary: parsed.summary,
                                    options: parsed.options,
                                    timeout_ms: None,
                                })?
                                .map_err(|refusal| format!("Escalation refused: {refusal:?}"))?;
                            dl.pause();
                            let resolution = opened.wait.await;
                            dl.resume();
                            match resolution {
                                Ok(SubagentEscalationResolution::Answered { reply, .. }) => {
                                    Ok(aiden_agent_core::AgentToolResult {
                                        content: vec![Content::text(reply)],
                                        details: Some(json!({ "status": "answered" })),
                                        ..aiden_agent_core::AgentToolResult::default()
                                    })
                                }
                                Ok(SubagentEscalationResolution::TimedOut) => Err("Escalation timed out.".to_owned()),
                                Ok(SubagentEscalationResolution::Cancelled { reason }) => Err(reason),
                                Err(_) => Err("Escalation channel closed.".to_owned()),
                            }
                        })
                    }),
                });
            }

            let auth_check = authority.clone();
            let current_auth = Arc::clone(&input.current_authority);
            let now_check = Arc::clone(&now);
            let cancel_check = input.cancel.clone();
            let before_tool: CliSubagentBeforeToolFn = Arc::new(move |_name, _id, _args| {
                let auth = auth_check.clone();
                let current = Arc::clone(&current_auth);
                let now_f = Arc::clone(&now_check);
                let cancel = cancel_check.clone();
                Box::pin(async move {
                    assert_cli_background_tool_authority(&auth, current().as_ref(), || now_f(), cancel.is_cancelled())
                })
            });

            let provider_id = input.provider_id.unwrap_or_else(|| "openai".to_owned());
            let run_out = run_cli_subagent_with_deadline(
                CliSubagentRunInput {
                    agent_dir,
                    config_dir,
                    home_dir: Some(home_dir),
                    workspace_root: PathBuf::from(&input.workspace_root),
                    role: input.role,
                    label: input.label,
                    task: input.task,
                    runtime_provider_id: Some(provider_id.clone()),
                    model_provider: provider_id,
                    model_id: input.model_id,
                    context_mode: authority.context,
                    initial_messages: Vec::new(),
                    workspace_read: authority.capabilities.workspace_read,
                    workspace_write: false,
                    shell: false,
                    permission: input.permission,
                    acceptance_attestation_required: false,
                    custom_agent: None,
                    output_schema: input.output_schema,
                    v2_authority: Some(authority.clone()),
                    current_v2_authority: Some(input.current_authority),
                    memory_store: None,
                    memory_scope_key: None,
                    memory_agent_name: None,
                    response_model_verification: None,
                    budgets: CliSubagentBudgets {
                        deadline_ms: authority.budgets.deadline_ms.max(1),
                        max_turns: authority.budgets.max_turns.max(1) as usize,
                        max_tool_calls: authority.budgets.max_tool_calls.max(1) as usize,
                        max_output_chars: authority.budgets.max_output_chars.max(1) as usize,
                        ..CliSubagentBudgets::default()
                    },
                    tools,
                    before_tool: Some(before_tool),
                    cancel: input.cancel,
                    steer_rx: input.steer_rx,
                    safe_boundary: input.safe_boundary,
                    transcript: input.transcript,
                    stream_fn,
                    model_override: None,
                    env,
                },
                deadline_ctrl,
            )
            .await;
            Ok(run_out.result)
        })
    })
}

/// Real default CLI acceptance reviewer (`packages/cli/src/background-subagents.ts:367-417`):
/// builds read-only reviewer tools via `build_subagent_capability_tools` and runs `run_cli_subagent`.
fn default_cli_acceptance_reviewer(
    agent_dir: PathBuf,
    config_dir: Option<PathBuf>,
    home_dir: PathBuf,
    env: HashMap<String, String>,
    stream_fn: Option<Arc<dyn StreamFn>>,
) -> CliAcceptanceReviewerFn {
    Arc::new(move |review_input: SubagentAcceptanceReviewerDispatchInput| {
        let agent_dir = agent_dir.clone();
        let config_dir = config_dir.clone();
        let home_dir = home_dir.clone();
        let env = env.clone();
        let stream_fn = stream_fn.clone();
        Box::pin(async move {
            let built = build_subagent_capability_tools(
                Path::new(&review_input.workspace_root),
                "full",
                &SubagentCapabilityRequest {
                    kind: "subagent".to_owned(),
                    role: "reviewer".to_owned(),
                    feature_policy: None,
                    inherited_ceiling: Some(vec![
                        "read_file".to_owned(),
                        "list_dir".to_owned(),
                        "glob".to_owned(),
                        "grep".to_owned(),
                    ]),
                },
            );
            let tools = match built {
                Ok(b) => tool_specs_to_assembled_child_tools(b.tools),
                Err(err) => {
                    let mut res = build_task_result(
                        SubagentRole::Reviewer,
                        review_input.request.label,
                        SubagentTaskStatus::Failed,
                        String::new(),
                    );
                    res.warning = Some(err);
                    return res;
                }
            };
            let cancel_check = review_input.signal.clone();
            let before_tool: CliSubagentBeforeToolFn = Arc::new(move |_name, _id, _args| {
                let c = cancel_check.clone();
                Box::pin(async move {
                    if c.is_cancelled() { Err("Acceptance reviewer cancelled.".to_owned()) } else { Ok(()) }
                })
            });
            let resolved_model =
                review_input.request.model.as_deref().map(str::trim).filter(|s| !s.is_empty()).and_then(|spec| {
                    if let Some((p, m)) = spec.split_once('/') {
                        let p = p.trim();
                        let m = m.trim();
                        (!p.is_empty() && !m.is_empty()).then(|| (p.to_owned(), m.to_owned()))
                    } else {
                        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
                        let (_, book) = default_stream_for_dirs(&agent_dir, config_dir.as_deref(), &home_dir, clock);
                        book.all()
                            .into_iter()
                            .find(|p| p.default_model.as_deref() == Some(spec) || p.models.iter().any(|m| m == spec))
                            .map(|p| (p.id, spec.to_owned()))
                    }
                });
            let Some((provider_id, model_id)) = resolved_model else {
                let mut res = build_task_result(
                    SubagentRole::Reviewer,
                    review_input.request.label,
                    SubagentTaskStatus::Failed,
                    String::new(),
                );
                res.warning = Some("Acceptance reviewer requires a configured provider and model.".to_owned());
                return res;
            };
            let out = run_cli_subagent(CliSubagentRunInput {
                agent_dir,
                config_dir,
                home_dir: Some(home_dir),
                workspace_root: PathBuf::from(&review_input.workspace_root),
                role: SubagentRole::Reviewer,
                label: review_input.request.label,
                task: review_input.request.task,
                runtime_provider_id: Some(provider_id.clone()),
                model_provider: provider_id,
                model_id,
                context_mode: SubagentContextModeV2::Fresh,
                initial_messages: Vec::new(),
                workspace_read: true,
                workspace_write: false,
                shell: false,
                permission: "ask".to_owned(),
                acceptance_attestation_required: false,
                custom_agent: None,
                output_schema: review_input.request.output_schema,
                v2_authority: Some(review_input.authority.clone()),
                current_v2_authority: Some({
                    let auth = review_input.authority.clone();
                    let sig = review_input.signal.clone();
                    Arc::new(move || (!sig.is_cancelled()).then(|| auth.clone()))
                }),
                memory_store: None,
                memory_scope_key: None,
                memory_agent_name: None,
                response_model_verification: None,
                budgets: CliSubagentBudgets::default(),
                tools,
                before_tool: Some(before_tool),
                cancel: review_input.signal,
                steer_rx: None,
                safe_boundary: None,
                transcript: None,
                stream_fn,
                model_override: None,
                env,
            })
            .await;
            out.result
        })
    })
}
