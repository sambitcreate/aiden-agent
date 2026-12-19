//! Headless `aiden serve` daemon turns, CLI runtime surface, and extension wiring
//! (v0.6 parity with `packages/cli/src/daemon-chats.ts`, `daemon-turn-lifecycle.ts`,
//! `daemon-approvals.ts`, `daemon-session-settings.ts`, `daemon-compaction-memory.ts`,
//! `cli-agents-instructions.ts`, `cli.ts`, `cli-runtime.ts`, `commands.ts`,
//! `mcp-config-migration.ts`, `extensions/aiden-settings.ts`, `extensions/memory-scope.ts`,
//! `extensions/advisor.ts`, and `pi-bridge/adapt-aiden-extension.ts`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::{self, Read as _, Write};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_agent_core::{
    AgentError, AgentMessage, AgentTool, AssistantEventStream, CancelSignal, SpecTool, StreamFn, StreamRequest,
    ToolUpdates, convert_to_llm, tool_declaration,
};
use aiden_agent_runtime::journal::JournalSession;
use aiden_agent_runtime::session::{CompactionAppend, EntryKind, SessionPort};
use aiden_approvals::coordinator::{
    AbortSignal as ApprovalAbortSignal, ApprovalOutcome, ApprovalRequest, ToolApprovalCoordinator, ToolApprovalPrompt,
};
use aiden_approvals::text::utf16_len;
use aiden_chat_orchestration::admission::{ChatTurnAdmission, ChatTurnAdmissionOptions, ChatTurnLease};
use aiden_chat_orchestration::host_runs::{HostRunOrigin, HostRunPromptResolution, HostRunRegistry, HostRunSummary};
use aiden_chat_orchestration::mcp::{McpManager, load_mcp_servers_from_value};
use aiden_chat_orchestration::owner::remote_device_document_prefix;
use aiden_chats::deletion::{ChatDeletionGate, OwnedChatDeletionRelease};
use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};
use aiden_compaction::engine::{CompactionSettings, compute_file_lists, prepare_compaction};
use aiden_compaction::facts::{memory_fact_lines_in_branch, without_memory_facts, without_stated_memory_facts};
use aiden_core::{Clock, EnvSnapshot, IdSource, RandomIds, SystemClock};
use aiden_extensions::agents_instructions::AGENTS_INSTRUCTION_READ_BYTES;
use aiden_extensions::rpiv_todo::{create_todo_extension_runtime, replay_todo_state_entries};
use aiden_generation_core::prompt_cache::with_prompt_cache_breakpoints_payload;
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_genui_core::aiden_ui::compile::{CompileAumOptions, compile_aum};
use aiden_genui_core::aiden_ui::fallback_text::FallbackTextOptions;
use aiden_genui_core::aiden_ui::types::{AIDEN_UI_CATALOG_VERSION, AIDEN_UI_LIMITS, ChatUiVisualV1};
use aiden_hooks::config::tool_call_idempotency_key;
use aiden_hooks::service::HookService;
use aiden_hooks::surface::{
    SurfaceHookTarget, SurfaceHooks, hook_ask_text, hook_block_text, hook_post_tool_additions, hook_stop_continuation,
    hook_tool_payload,
};
use aiden_hooks::types::{HookEvent, HookPayload, HookPermissionDecision};
use aiden_hooks::workspace_chat::{
    MAX_STOP_HOOK_CONTINUATIONS, WorkspaceChatHookTarget, hook_context_message, hook_notice_lines,
    hook_turn_context_text, workspace_chat_hook_scopes,
};
use aiden_json::{Object, Value, json};
use aiden_limits::persistence::StoreSeams;
use aiden_limits::ports::{DataStoreUsagePersistence, usage_store_file};
use aiden_limits::usage_accounting::reported_tokens;
use aiden_limits::usage_store::{
    UsageCostStatus, UsageRequestRecord, UsageRequestStatus, UsageStore, UsageStoreOptions, UsageSummary,
};
use aiden_limits::zone::UTC;
use aiden_memory::shared::shared_workspace_scope_id;
use aiden_memory::store::MemoryProvenance;
use aiden_memory::writer::{MemoryFactInput, MemoryScope as WriterMemoryScope, MemoryStore};
use aiden_pi_ai::catalog::{pi_default_model_for, pinned_models};
use aiden_pi_ai::catalog_generated::BUILTIN_PROVIDERS;
use aiden_pi_ai::env_api_keys::{api_key_env_vars, env_api_key};
use aiden_pi_ai::prompt_cache_lifetimes::PromptCacheConfig;
use aiden_pi_ai::transport::{Client, PayloadFn, prepare_with_payload, stream_simple_with_payload};
use aiden_pi_ai::types::{
    API_ANTHROPIC_MESSAGES, API_GOOGLE_GENERATIVE_AI, API_OPENAI_COMPLETIONS, AssistantMessage, CacheRetention,
    Content, Context, ImageContent, Message, MessageContent, Model, ModelCost, SimpleStreamOptions, StopReason,
    SystemMessage, Tool, ToolCall, ToolResultMessage, Usage, UserMessage,
};
use aiden_pi_ai::{AbortHandle, AssistantMessageEvent};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use aiden_providers::generation_runtime::without_message_threads;
use aiden_providers::pi_metadata::pi_model_metadata_for;
use aiden_providers::pi_remote_catalog::{Credential, oauth_credential};
use aiden_remote_crypto::{OsRandom, RandomSource, open_aes_gcm, seal_aes_gcm};
use aiden_remote_host::chats::project_chat;
use aiden_remote_host::ports::ModelsPort;
use aiden_remote_host::visuals::{ServerArtifactsOptions, ServerArtifactsTools};
use aiden_remote_server::catalog::RemoteModels;
use aiden_tools::bounded_shell::agent_run_command_env;
use aiden_tools::coding::{
    AssertReadPath, CodingToolsOptions, PinnedWorkspaceIdentity, build_coding_tools, build_pinned_coding_tools,
    is_environment_secret_path, is_protected_agent_config_path, summarize_tool_call,
};
use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use aiden_tools::seam::{ToolCall as SpecToolCall, ToolSpec};
use aiden_tools::web::serve_web_search_tool;
use base64::Engine as _;
use rustix::fs::{FlockOperation, flock};
use sha2::{Digest as _, Sha256};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::serve_lifetime::{ServeLease, acquire_lease as acquire_serve_lease};

/// Boxed async future helper.
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ===========================================================================
// 1. Atomic JSON, file leases & workspace registry (packages/cli/src/state.ts, workspaces.ts)
// ===========================================================================

/// Writes `value` atomically to `path` as formatted JSON.
pub fn atomic_json(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
    let body = format!("{}\n", aiden_json::to_string(value));
    fs::write(&tmp, body).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| {
        fs::remove_file(&tmp).ok();
        e.to_string()
    })
}

/// Reads JSON from `path`; returns `Ok(None)` when absent, `Err` when unreadable or invalid JSON.
pub fn read_json_optional(path: &Path) -> Result<Option<Value>, String> {
    match fs::read_to_string(path) {
        Ok(text) => aiden_json::parse(&text).map(Some).map_err(|e| format!("{}: {e}", path.display())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

/// A cross-process `flock`-backed lease (`<target>.lock` + `<target>.lease.lock`) delegating to
/// [`crate::serve_lifetime::ServeLease`]. Automatically recovers stale locks left behind by crashed
/// processes and releases both the lock directory and OS `flock` on drop.
pub struct FileLease {
    inner: Mutex<ServeLease>,
}

impl FileLease {
    /// Releases the lock directory and OS `flock` (idempotent).
    pub fn release(&self) -> Result<(), String> {
        lock(&self.inner).release();
        Ok(())
    }
}

/// Acquires an exclusive cross-process `flock`-guarded lease beside `target`, automatically
/// recovering stale lock directories left behind by dead owners.
pub fn acquire_lease(target: &Path) -> Result<FileLease, String> {
    let lease = acquire_serve_lease(target, false, None)?;
    Ok(FileLease { inner: Mutex::new(lease) })
}

/// Access tier for a CLI-registered workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceAccess {
    /// Tools run without prompts.
    Full,
    /// Tools ask the owner for approval before running.
    Ask,
    /// Workspace tools and workspace `AGENTS.md` are disabled.
    None,
}

impl WorkspaceAccess {
    /// Canonical string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Ask => "ask",
            Self::None => "none",
        }
    }

    /// Parses `"full"`, `"ask"`, or `"none"`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "full" => Some(Self::Full),
            "ask" => Some(Self::Ask),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// One workspace record in `<agentDir>/workspaces.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliWorkspace {
    /// Stable workspace id.
    pub id: String,
    /// Lexical folder path.
    pub folder_path: String,
    /// Canonical folder path captured when registered.
    pub canonical_path: String,
    /// Access tier.
    pub access: WorkspaceAccess,
    /// Per-workspace memory switch (`None` defaults to enabled).
    pub memory_enabled: Option<bool>,
}

impl CliWorkspace {
    fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("id", Value::from(self.id.as_str()));
        obj.insert("folderPath", Value::from(self.folder_path.as_str()));
        obj.insert("canonicalPath", Value::from(self.canonical_path.as_str()));
        obj.insert("access", Value::from(self.access.as_str()));
        if let Some(enabled) = self.memory_enabled {
            obj.insert("memoryEnabled", Value::Bool(enabled));
        }
        Value::Object(obj)
    }

    fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let id = obj.get("id").and_then(Value::as_str)?.to_owned();
        let folder_path = obj.get("folderPath").and_then(Value::as_str)?.to_owned();
        let canonical_path =
            obj.get("canonicalPath").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| folder_path.clone());
        let access =
            obj.get("access").and_then(Value::as_str).and_then(WorkspaceAccess::parse).unwrap_or(WorkspaceAccess::Ask);
        let memory_enabled = obj.get("memoryEnabled").and_then(Value::as_bool);
        Some(Self { id, folder_path, canonical_path, access, memory_enabled })
    }
}

fn workspaces_file(agent_dir: &Path) -> PathBuf {
    agent_dir.join("workspaces.json")
}

/// Loads registered CLI workspaces.
pub fn load_cli_workspaces(agent_dir: &Path) -> Result<Vec<CliWorkspace>, String> {
    let Some(value) = read_json_optional(&workspaces_file(agent_dir))? else {
        return Ok(Vec::new());
    };
    let arr = value.as_array().ok_or_else(|| "workspaces.json is not an array".to_owned())?;
    Ok(arr.iter().filter_map(CliWorkspace::from_value).collect())
}

fn save_cli_workspaces(agent_dir: &Path, items: &[CliWorkspace]) -> Result<(), String> {
    let values: Vec<Value> = items.iter().map(CliWorkspace::to_value).collect();
    atomic_json(&workspaces_file(agent_dir), &Value::Array(values))
}

/// `workspaceCommand(agentDir, args)`: supports `add <path>`, `access <id> <full|ask|none>`, `list`, `remove <id>`.
pub fn workspace_command(agent_dir: &Path, args: &[&str]) -> Result<CliWorkspace, String> {
    let mut items = load_cli_workspaces(agent_dir)?;
    match args {
        ["add", raw_path] => {
            let folder = PathBuf::from(raw_path);
            let canonical = fs::canonicalize(&folder).map_err(|e| format!("Invalid workspace folder: {e}"))?;
            let lexical = canonical.to_string_lossy().into_owned();
            if let Some(existing) = items.iter().find(|w| w.canonical_path == lexical) {
                return Ok(existing.clone());
            }
            let ws = CliWorkspace {
                id: format!("ws_{}", uuid::Uuid::new_v4().simple()),
                folder_path: lexical.clone(),
                canonical_path: lexical,
                access: WorkspaceAccess::Ask,
                memory_enabled: None,
            };
            items.push(ws.clone());
            save_cli_workspaces(agent_dir, &items)?;
            Ok(ws)
        }
        ["access", id, tier] => {
            let access = WorkspaceAccess::parse(tier).ok_or_else(|| format!("Invalid access tier: {tier}"))?;
            let found = items.iter_mut().find(|w| w.id == *id).ok_or_else(|| format!("Workspace {id} not found."))?;
            found.access = access;
            let updated = found.clone();
            save_cli_workspaces(agent_dir, &items)?;
            Ok(updated)
        }
        _ => Err("Usage: workspace add <path> | access <id> <full|ask|none>".to_owned()),
    }
}

fn folder_matches_unrelocated(folder_path: &str, expected_canonical: &str) -> bool {
    let path = Path::new(folder_path);
    let Ok(link_meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if link_meta.file_type().is_symlink() || !link_meta.is_dir() {
        return false;
    }
    let Ok(real) = fs::canonicalize(path) else {
        return false;
    };
    real.to_string_lossy() == expected_canonical
}

/// `accessFor(agentDir, folderPath)`: fails closed to `None` when the folder is relocated behind a symlink or missing.
pub fn access_for(agent_dir: &Path, folder_path: &Path) -> WorkspaceAccess {
    let Ok(link_meta) = fs::symlink_metadata(folder_path) else {
        return WorkspaceAccess::None;
    };
    if link_meta.file_type().is_symlink() || !link_meta.is_dir() {
        return WorkspaceAccess::None;
    }
    let Ok(canonical) = fs::canonicalize(folder_path) else {
        return WorkspaceAccess::None;
    };
    let canonical_str = canonical.to_string_lossy();
    let Ok(items) = load_cli_workspaces(agent_dir) else {
        return WorkspaceAccess::None;
    };
    items
        .into_iter()
        .find(|w| {
            w.canonical_path == canonical_str.as_ref() && folder_matches_unrelocated(&w.folder_path, &w.canonical_path)
        })
        .map_or(WorkspaceAccess::None, |w| w.access)
}

/// `accessForWorkspace(agentDir, workspaceId)`: fails closed to `None` when missing or relocated behind a symlink.
pub fn access_for_workspace(agent_dir: &Path, workspace_id: &str) -> WorkspaceAccess {
    let Ok(items) = load_cli_workspaces(agent_dir) else {
        return WorkspaceAccess::None;
    };
    let Some(ws) = items.into_iter().find(|w| w.id == workspace_id) else {
        return WorkspaceAccess::None;
    };
    if ws.access == WorkspaceAccess::None {
        return WorkspaceAccess::None;
    }
    if !folder_matches_unrelocated(&ws.folder_path, &ws.canonical_path) {
        return WorkspaceAccess::None;
    }
    ws.access
}

// ===========================================================================
// 2. Extensions bridge, aiden.json settings & memory scope (extensions.test.mjs)
// ===========================================================================

/// Tool descriptor accepted by [`aiden_extension_to_inline_factory`].
#[derive(Clone)]
pub struct BridgeTool {
    /// Tool name.
    pub name: String,
    /// Optional human-readable description.
    pub description: String,
}

/// Structural mirror of Aiden's `PiAgentRuntimeExtension`.
#[derive(Clone)]
pub struct AidenExtensionShape {
    /// Stable identity used for diagnostics.
    pub id: String,
    /// Optional static system prompt contribution.
    pub system_prompt: Option<String>,
    /// Tools contributed to this session.
    pub tools: Vec<BridgeTool>,
}

/// Result of invoking a `before_agent_start` handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeforeAgentStartResult {
    /// Chained system prompt.
    pub system_prompt: String,
}

/// Hook handler signature for `before_agent_start`.
pub type BeforeAgentStartHandler = Arc<dyn Fn(&str) -> BeforeAgentStartResult + Send + Sync>;

/// Extension registrar target matching Pi's `ExtensionAPI` surface (`registerTool`, `on`).
#[derive(Default)]
pub struct InlineExtensionApi {
    /// Registered tool names in order.
    pub registered_tools: Vec<String>,
    /// Event handlers keyed by event name.
    pub before_agent_start: Vec<BeforeAgentStartHandler>,
}

impl InlineExtensionApi {
    /// Registers a tool.
    pub fn register_tool(&mut self, tool: BridgeTool) {
        self.registered_tools.push(tool.name);
    }

    /// Registers a `before_agent_start` handler.
    pub fn on_before_agent_start(&mut self, handler: BeforeAgentStartHandler) {
        self.before_agent_start.push(handler);
    }

    /// Runs every `before_agent_start` handler in registration order.
    pub fn run_before_agent_start(&self, base_prompt: &str) -> BeforeAgentStartResult {
        let mut current = base_prompt.to_owned();
        for handler in &self.before_agent_start {
            current = handler(&current).system_prompt;
        }
        BeforeAgentStartResult { system_prompt: current }
    }
}

/// Inline extension factory produced by [`aiden_extension_to_inline_factory`].
pub struct InlineExtension {
    /// Inline extension name.
    pub name: String,
    /// Registration callback.
    pub factory: Box<dyn Fn(&mut InlineExtensionApi) + Send + Sync>,
}

/// Converts an Aiden desktop extension into a Pi inline extension factory.
pub fn aiden_extension_to_inline_factory(name: &str, extension: AidenExtensionShape) -> InlineExtension {
    InlineExtension {
        name: name.to_owned(),
        factory: Box::new(move |api| {
            for tool in &extension.tools {
                api.register_tool(tool.clone());
            }
            if let Some(prompt_block) = extension.system_prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let block = prompt_block.to_owned();
                api.on_before_agent_start(Arc::new(move |base| BeforeAgentStartResult {
                    system_prompt: format!("{base}\n\n{block}"),
                }));
            }
        }),
    }
}

/// App control policy stored in `<agentDir>/aiden.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppControlPolicy {
    /// Disabled (fail-closed default on unknown values).
    Disabled,
    /// Ask before acting.
    Ask,
    /// Allow safe operations.
    Safe,
}

impl AppControlPolicy {
    /// Canonical wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Ask => "ask",
            Self::Safe => "safe",
        }
    }
}

/// Device-local CLI settings persisted at `<agentDir>/aiden.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AidenCliSettings {
    /// Optional memory flag.
    pub memory_enabled: Option<bool>,
    /// Optional skills flag.
    pub skills_enabled: Option<bool>,
    /// Optional app control policy.
    pub app_control_policy: Option<AppControlPolicy>,
}

/// Path to `<agentDir>/aiden.json`.
pub fn aiden_settings_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join("aiden.json")
}

fn normalize_aiden_settings(value: &Value) -> AidenCliSettings {
    let Some(obj) = value.as_object() else {
        return AidenCliSettings::default();
    };
    let memory_enabled = obj.get("memoryEnabled").and_then(Value::as_bool);
    let skills_enabled = obj.get("skillsEnabled").and_then(Value::as_bool);
    let app_control_policy = obj.get("appControlPolicy").map(|raw| match raw.as_str() {
        Some("disabled") => AppControlPolicy::Disabled,
        Some("ask") => AppControlPolicy::Ask,
        Some("safe") => AppControlPolicy::Safe,
        // Unknown or wrong-typed policy fails closed.
        _ => AppControlPolicy::Disabled,
    });
    AidenCliSettings { memory_enabled, skills_enabled, app_control_policy }
}

/// Reads and strictly normalizes `<agentDir>/aiden.json`. Rejects corrupt JSON.
pub fn read_aiden_settings(agent_dir: &Path) -> Result<AidenCliSettings, String> {
    let Some(value) = read_json_optional(&aiden_settings_path(agent_dir))? else {
        return Ok(AidenCliSettings::default());
    };
    Ok(normalize_aiden_settings(&value))
}

/// Merges normalized `settings` into `<agentDir>/aiden.json`, preserving unrelated keys.
pub fn write_aiden_settings(agent_dir: &Path, settings: &AidenCliSettings) -> Result<(), String> {
    let file = aiden_settings_path(agent_dir);
    let lease = acquire_lease(&file)?;
    let result = (|| {
        let mut current = match read_json_optional(&file)? {
            Some(Value::Object(obj)) => obj,
            _ => Object::new(),
        };
        if let Some(enabled) = settings.memory_enabled {
            current.insert("memoryEnabled", Value::Bool(enabled));
        }
        if let Some(enabled) = settings.skills_enabled {
            current.insert("skillsEnabled", Value::Bool(enabled));
        }
        if let Some(policy) = settings.app_control_policy {
            current.insert("appControlPolicy", Value::from(policy.as_str()));
        }
        atomic_json(&file, &Value::Object(current))
    })();
    lease.release().ok();
    result
}

/// Shared `ws-<24 hex>` memory scope id matching desktop `SAFE_ID` charset `/^[A-Za-z0-9._:-]{1,160}$/`.
pub fn workspace_scope_id(workspace_root: &Path) -> String {
    shared_workspace_scope_id(workspace_root)
}

/// Two-level memory gate: global `aiden.json` + per-workspace `workspaces.json`.
pub fn memory_enabled_for(agent_dir: &Path, workspace_root: Option<&Path>) -> Result<bool, String> {
    if read_aiden_settings(agent_dir)?.memory_enabled == Some(false) {
        return Ok(false);
    }
    let Some(root) = workspace_root else {
        return Ok(true);
    };
    let canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let Some(raw) = read_json_optional(&workspaces_file(agent_dir)).ok().flatten() else {
        return Ok(read_json_optional(&workspaces_file(agent_dir)).is_ok());
    };
    let Some(entries) = raw.as_array() else {
        return Ok(false);
    };
    for entry in entries {
        let Some(obj) = entry.as_object() else { continue };
        let Some(folder) = obj.get("folderPath").and_then(Value::as_str) else { continue };
        let entry_path = fs::canonicalize(folder).unwrap_or_else(|_| PathBuf::from(folder));
        if entry_path == canonical {
            return Ok(obj.get("memoryEnabled").and_then(Value::as_bool) != Some(false));
        }
    }
    Ok(true)
}

// ===========================================================================
// 3. CLI runtime surface, help, warnings, MCP migration & transport (runtime.test.mjs)
// ===========================================================================

/// Every first word `dispatch_cli_command` accepts (`packages/cli/src/commands.ts`).
pub const CLI_COMMANDS: &[&str] = &[
    "serve",
    "service",
    "remote",
    "apps",
    "auth",
    "provider",
    "workspace",
    "mcp",
    "hooks",
    "schedule",
    "bots",
    "telegram",
    "speech",
    "app",
    "catalog",
    "web-search",
    "search",
    "import",
    "export",
    "files",
    "git",
    "worktree",
    "telemetry",
    "help",
];

/// Static help text printed by bare `aiden`, `aiden help`, and `aiden --help`.
pub const CLI_COMMAND_HELP: &str = "\
Aiden commands:
  serve [--no-remote] [--pair lan|tailscale|--no-pair] [--daemon] | stop | status
                                            Server for phones and other clients (Remote on by default)
  service install [--network local|tailscale|both] [--no-pair] | uninstall | status
                                            Run the server at login and boot (systemd or launchd)
  remote status|devices|pair lan|tailscale|pair-status|pair-cancel <id>|revoke <id>|roots|approve-root <path>
  remote network local|tailscale|both        Who can reach the server; Tailscale is set up for you
  remote check                               Check each step a phone needs to reach the server, with fixes
  remote remove-root <id>|mode lan|tailscale|both|tailscale-connect|tailscale-disconnect|tailscale-review|tailscale-takeover <token>|tailscale-reconcile
                                            Advanced Remote roots and Tailscale controls
  apps list|connect <name> [--access read|supervised]|revoke <id>|on|off
                                            Outside apps (Claude Code, Codex) on the local /mcp endpoint
  auth list|login|logout                     Provider credentials (OAuth or API key)
  provider list|import <models.json>         Custom OpenAI-compatible/Ollama/LM Studio providers
  workspace list|add|remove|access|scratch    Workspace registry and tool approval tiers
  mcp list|presets|add|preset|login|logout|remove  MCP servers and browser OAuth
  hooks list|approve <id> <digest>|disable <id>|enable <id>|test <id> <digest>|pause|resume
                                            Commands Aiden runs on chat, Bot and routine events
  schedule list|status|save <file>|preview <cron> [timezone]|runs|notifications [since-ms]|run|pause|resume|remove <id>
  bots list|get|catalog|notice|acknowledge|create|update|access|chat|chat-access|pause|unpause <id>
  bots enable-durable                       Back up legacy Bot history; restart daemon to switch
  bots session|send|resume|dismiss|stop|delete|approvals|approve
  telegram status|connect|configure <file>|disable|disconnect
  speech status|download|select|delete <id>|transcribe <pcm16-file> <model-id>
  app help|status|get <topic>|set <control> <value> <revision> [operation-id]
  catalog refresh|models-dev fetch|models-dev status
  web-search show|import <settings.json>     Provider routing; keys from environment
  search <query>                            Search all session titles/previews
  import <desktop-journal|aiden-chat.json>   Copy a conversation into a new local session (search, export)
  export <session.jsonl> [output.aiden-chat.json]
  files list|read <relative-path>           Inspect bounded workspace files
  git status|review|branches|worktrees
  worktree list|create <branch>|remove <path>
  telemetry status|on|off                   Anonymous usage and crash data
  help | --version
";

/// Usage text printed by `aiden serve --help`.
pub const SERVE_USAGE: &str = "\
Usage: aiden serve [--no-remote] [--pair lan|tailscale|--no-pair] [--daemon] | stop | status\n";

/// Error line when the CLI starts in a deleted working directory.
pub const DELETED_WORKING_DIRECTORY_MESSAGE: &str =
    "aiden: The current folder no longer exists. Change to an existing folder and try again.";

/// Error line for flags, modes, commands, or bare prompts of the removed interactive CLI.
pub const REMOVED_INTERACTIVE_CLI_MESSAGE: &str =
    "aiden: the interactive CLI was removed; run `aiden serve` or `aiden help`.";

const REMOVED_COMMANDS: &[&str] = &["chat", "reset", "selfcheck", "theme"];
const MAX_ECHOED_WORD: usize = 64;

/// CLI topics exposed by `aiden app` (`appearance` is desktop-only).
pub const CLI_APP_TOPICS: &[&str] = &["memory", "web-search", "skills"];

fn edit_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    for (i, &ac) in a_chars.iter().enumerate() {
        let mut curr = vec![i + 1; b_chars.len() + 1];
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = usize::from(ac != bc);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        prev = curr;
    }
    prev[b_chars.len()]
}

fn is_unsafe_echo_char(c: char) -> bool {
    if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
        return true;
    }
    // Unicode Format (Cf) characters: bidi overrides, zero-width spaces/joiners, word joiners, etc.
    matches!(
        c as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
    )
}

fn echoable_word(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let truncated = chars.len() > MAX_ECHOED_WORD;
    let mut out = String::new();
    for &ch in chars.iter().take(MAX_ECHOED_WORD) {
        if is_unsafe_echo_char(ch) {
            out.push_str(&format!("\\u{{{:x}}}", ch as u32));
        } else {
            out.push(ch);
        }
    }
    if truncated {
        out.push('…');
    }
    out
}

/// Computes the exact unknown-command or retired-interactive-CLI diagnostic line.
pub fn unknown_command_message(word: Option<&str>) -> String {
    let Some(word) = word else {
        return REMOVED_INTERACTIVE_CLI_MESSAGE.to_owned();
    };
    if word.starts_with('-') || word.chars().any(char::is_whitespace) || REMOVED_COMMANDS.contains(&word) {
        return REMOVED_INTERACTIVE_CLI_MESSAGE.to_owned();
    }
    let lower = word.to_lowercase();
    let distances: Vec<(&str, usize)> = CLI_COMMANDS.iter().map(|&cmd| (cmd, edit_distance(&lower, cmd))).collect();
    let best = distances.iter().map(|(_, d)| *d).min().unwrap_or(usize::MAX);
    let closest: Vec<&str> = distances.iter().filter(|(_, d)| *d == best).map(|(c, _)| *c).collect();
    let threshold = if word.chars().count() <= 4 { 1 } else { 2 };
    let suggestion = if best <= threshold && closest.len() == 1 {
        format!(" Did you mean `aiden {}`?", closest[0])
    } else {
        String::new()
    };
    format!("aiden: unknown command \"{}\".{} Run `aiden help`.", echoable_word(word), suggestion)
}

/// `isSqliteExperimentalWarning`: filters only `ExperimentalWarning` mentioning `SQLite`.
pub fn is_sqlite_experimental_warning(message: &str, warning_type: Option<&str>) -> bool {
    let is_experimental = warning_type == Some("ExperimentalWarning");
    if !is_experimental {
        return false;
    }
    // Word boundary check for `\bSQLite\b`.
    let bytes = message.as_bytes();
    let needle = b"SQLite";
    for idx in 0..=bytes.len().saturating_sub(needle.len()) {
        if &bytes[idx..idx + needle.len()] == needle {
            let left_ok = idx == 0 || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
            let right_idx = idx + needle.len();
            let right_ok =
                right_idx == bytes.len() || !(bytes[right_idx].is_ascii_alphanumeric() || bytes[right_idx] == b'_');
            if left_ok && right_ok {
                return true;
            }
        }
    }
    false
}

/// Filters emitted runtime warnings, dropping only the Node SQLite experimental warning.
pub fn filter_runtime_warnings(warnings: &[(&str, Option<&str>)]) -> Vec<String> {
    let mut out = Vec::new();
    for &(message, kind) in warnings {
        if is_sqlite_experimental_warning(message, kind) {
            continue;
        }
        let label = kind.unwrap_or("Warning");
        out.push(format!("{label}: {message}"));
    }
    out
}

/// Migrates legacy `<agentDir>/mcp.json` (an array of Aiden servers) to `aiden-mcp.json`,
/// never blocking on malformed or unreadable files (`packages/cli/src/mcp-config-migration.ts`).
pub fn migrate_aiden_mcp_config(agent_dir: &Path, stderr: &mut String) -> Result<(), String> {
    let legacy = agent_dir.join("mcp.json");
    let destination = agent_dir.join("aiden-mcp.json");
    let bytes = match fs::read(&legacy) {
        Ok(b) => b,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            let code = match err.kind() {
                io::ErrorKind::PermissionDenied => "EACCES",
                _ => "error",
            };
            stderr.push_str(&format!("aiden: skipped MCP migration; {} is unreadable ({code}).\n", legacy.display()));
            return Ok(());
        }
    };
    let text = String::from_utf8_lossy(&bytes);
    let data = match aiden_json::parse(&text) {
        Ok(v) => v,
        Err(_) => {
            stderr.push_str(&format!("aiden: skipped MCP migration; {} is not valid JSON.\n", legacy.display()));
            return Ok(());
        }
    };
    if !data.is_array() {
        return Ok(());
    }
    let lease = acquire_lease(&destination)?;
    let res = (|| {
        let backup = agent_dir.join("mcp.pre-pi-1.json");
        if !backup.exists() {
            let mut f =
                OpenOptions::new().write(true).create_new(true).mode(0o600).open(&backup).map_err(|e| e.to_string())?;
            f.write_all(&bytes).map_err(|e| e.to_string())?;
        }
        if !destination.exists() {
            atomic_json(&destination, &data)?;
        }
        let recovery_dir = agent_dir.join(format!(".mcp-migration-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&recovery_dir).map_err(|e| e.to_string())?;
        let claimed = recovery_dir.join("mcp.json");
        fs::rename(&legacy, &claimed).map_err(|e| e.to_string())?;
        Ok(())
    })();
    lease.release().ok();
    res
}

/// Snapshot of one `aiden app` topic (`memory`, `web-search`, `skills`).
pub fn cli_app_topic_snapshot(agent_dir: &Path, topic: &str) -> Result<Value, String> {
    let settings = read_aiden_settings(agent_dir)?;
    match topic {
        "memory" => Ok(json!({
            "topic": "memory",
            "rows": [
                {
                    "id": "memory.enabled",
                    "value": settings.memory_enabled.unwrap_or(true),
                    "editable": true,
                }
            ]
        })),
        "web-search" => Ok(json!({
            "topic": "web-search",
            "rows": [
                {
                    "id": "webSearch.enabled",
                    "value": false,
                    "editable": true,
                }
            ]
        })),
        "skills" => Ok(json!({
            "topic": "skills",
            "rows": [
                {
                    "id": "skills.enabled",
                    "value": settings.skills_enabled.unwrap_or(true),
                    "editable": false,
                    "disabledReason": "The Aiden server does not apply this setting. Change it in the Aiden Agent desktop app.",
                }
            ]
        })),
        _ => Err(
            "Usage: aiden app help [query] | status | get <topic> | set <control> <value> <revision> [operation-id]"
                .to_owned(),
        ),
    }
}

/// Resolves the CLI agent directory, honoring `AIDEN_CODING_AGENT_DIR` over `HOME`.
pub fn resolve_cli_agent_dir(env: &EnvSnapshot) -> PathBuf {
    if let Some(dir) = env.get("AIDEN_CODING_AGENT_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    let home = env.get("HOME").filter(|s| !s.is_empty()).unwrap_or(".");
    PathBuf::from(home).join(".aiden").join("agent")
}

/// Static CLI version reported by `--version` (matches `packages/cli/package.json`).
pub const CLI_PACKAGE_VERSION: &str = "0.1.0";

/// Evaluates static answers (`--version`, `-v`, bare, `help`, `--help`, `-h`) before loading runtime.
pub fn static_cli_answer(argv: &[&str], version_override: Option<&str>) -> Option<String> {
    if argv.len() == 1 && matches!(argv[0], "--version" | "-v") {
        let ver = version_override.unwrap_or(CLI_PACKAGE_VERSION);
        return Some(format!("{ver}\n"));
    }
    if argv.is_empty() || argv[0] == "help" || (argv.len() == 1 && matches!(argv[0], "--help" | "-h")) {
        return Some(CLI_COMMAND_HELP.to_owned());
    }
    None
}

/// Writes `text` to `writer`, swallowing `BrokenPipe` (`EPIPE`) quietly as `exitQuietlyOnClosedStdout` does.
pub fn write_stdout_quiet_on_epipe(writer: &mut dyn Write, text: &str) -> Result<(), String> {
    match writer.write_all(text.as_bytes()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

/// Configuration for the OpenAI ChatGPT subscription PKCE OAuth flow
/// (`packages/cli/dist/app/chunks/openai-chatgpt.js`).
#[derive(Debug, Clone)]
pub struct OpenAiChatGptOAuthConfig {
    /// Authorization endpoint (`https://auth.openai.com/api/accounts/authorize`).
    pub authorize_url: String,
    /// Token exchange endpoint (`https://auth.openai.com/api/accounts/oauth/token`).
    pub token_url: String,
    /// OAuth resource indicator (`https://api.openai.com/v1`).
    pub resource: String,
    /// Loopback redirect URI (`http://127.0.0.1:1455/auth/callback`).
    pub redirect_uri: String,
}

impl Default for OpenAiChatGptOAuthConfig {
    fn default() -> Self {
        Self {
            authorize_url: "https://auth.openai.com/api/accounts/authorize".to_owned(),
            token_url: "https://auth.openai.com/api/accounts/oauth/token".to_owned(),
            resource: "https://api.openai.com/v1".to_owned(),
            redirect_uri: "http://127.0.0.1:1455/auth/callback".to_owned(),
        }
    }
}

const OPENAI_CHATGPT_DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
const OPENAI_CHATGPT_DIRECT_TOKEN_SCOPE: &str = "chatgpt.tokens.use.direct";
const OPENAI_CHATGPT_SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const OPENAI_CHATGPT_EXPIRY_MARGIN_MS: i64 = 180_000;

fn oauth_random_base64url() -> String {
    let mut bytes = [0u8; 32];
    bytes[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn oauth_pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn parse_chatgpt_callback_url(
    input: &str,
    expected_redirect: &str,
    expected_state: &str,
) -> Result<(String, String), String> {
    let parsed =
        url::Url::parse(input.trim()).map_err(|_| "Paste the full callback URL from the browser".to_owned())?;
    let expected = url::Url::parse(expected_redirect).map_err(|e| format!("Invalid redirect URI: {e}"))?;
    if parsed.origin() != expected.origin() || parsed.path() != expected.path() {
        return Err(format!("The pasted callback URL must start with {expected_redirect}"));
    }
    let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    if let Some(err) = params.get("error").filter(|s| !s.is_empty()) {
        return Err(format!("ChatGPT authorization failed: {err}"));
    }
    let code = params
        .get("code")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing authorization code".to_owned())?;
    let state = params
        .get("state")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing OAuth state".to_owned())?;
    if state != expected_state {
        return Err("OAuth state mismatch".to_owned());
    }
    let client_id = params
        .get("client_id")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OpenAI OAuth registration callback did not contain an issued client ID".to_owned())?;
    Ok((code.to_owned(), client_id.to_owned()))
}

/// Runs the OpenAI ChatGPT PKCE OAuth login flow using `config`: validates `device_id` before any
/// prompt or network I/O, constructs the S256 PKCE authorization URL, verifies the callback `state`,
/// exchanges the authorization code at `config.token_url`, and returns a real OAuth [`Credential`].
pub fn openai_chatgpt_oauth_login_with_config(
    device_id: Option<&str>,
    config: &OpenAiChatGptOAuthConfig,
    prompt: impl FnOnce() -> Result<String, String>,
    notify: impl FnOnce(&str) -> Result<(), String>,
) -> Result<Credential, String> {
    let Some(id) = device_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err("ChatGPT OAuth requires a device ID.".to_owned());
    };
    let verifier = oauth_random_base64url();
    let challenge = oauth_pkce_challenge(&verifier);
    let state = oauth_random_base64url();
    let mut authorize = url::Url::parse(&config.authorize_url).map_err(|e| format!("Invalid authorize URL: {e}"))?;
    authorize
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", OPENAI_CHATGPT_DYNAMIC_CLIENT_ID)
        .append_pair("redirect_uri", &config.redirect_uri)
        .append_pair("scope", OPENAI_CHATGPT_SCOPE)
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", &config.resource)
        .append_pair("device_id", id);
    notify(authorize.as_str())?;
    let callback_input = prompt()?;
    let (code, client_id) = parse_chatgpt_callback_url(&callback_input, &config.redirect_uri, &state)?;

    let form_body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", &code)
        .append_pair("redirect_uri", &config.redirect_uri)
        .append_pair("client_id", &client_id)
        .append_pair("code_verifier", &verifier)
        .append_pair("resource", &config.resource)
        .finish();
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let response = agent
        .post(&config.token_url)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .send(form_body.as_bytes())
        .map_err(|e| format!("OpenAI OAuth token request failed: {e}"))?;
    let status = response.status().as_u16();
    let mut body = response.into_body();
    let text = body.read_to_string().map_err(|e| format!("OpenAI OAuth token response unreadable: {e}"))?;
    if !(200..300).contains(&status) {
        return Err(format!("OpenAI OAuth token request failed ({status}): {text}"));
    }
    let parsed = aiden_json::parse(&text).map_err(|e| format!("OpenAI OAuth token response invalid JSON: {e}"))?;
    let obj = parsed.as_object().ok_or_else(|| "OpenAI OAuth token response must be an object".to_owned())?;
    let access = obj
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OpenAI OAuth token response has invalid access_token".to_owned())?;
    let refresh = obj
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OpenAI OAuth token response has invalid refresh_token".to_owned())?;
    let scope = obj
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OpenAI OAuth token response has invalid scope".to_owned())?;
    let expires_in = obj
        .get("expires_in")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or_else(|| "OpenAI OAuth token response has invalid expires_in".to_owned())?;
    if !scope.split_whitespace().any(|s| s == OPENAI_CHATGPT_DIRECT_TOKEN_SCOPE) {
        return Err(format!("OpenAI OAuth grant did not include {OPENAI_CHATGPT_DIRECT_TOKEN_SCOPE}"));
    }
    let now_ms = SystemClock::new().now_ms();
    let expires = now_ms + (expires_in * 1000.0) as i64 - OPENAI_CHATGPT_EXPIRY_MARGIN_MS;
    let mut cred = oauth_credential(access, refresh, expires);
    if let Some(obj) = cred.as_object_mut() {
        obj.insert("clientId", Value::from(client_id));
    }
    Ok(cred)
}

/// Runs the OpenAI ChatGPT PKCE OAuth login flow against the default OpenAI endpoints.
pub fn openai_chatgpt_oauth_login(
    device_id: Option<&str>,
    prompt: impl FnOnce() -> Result<String, String>,
    notify: impl FnOnce(&str) -> Result<(), String>,
) -> Result<Credential, String> {
    openai_chatgpt_oauth_login_with_config(device_id, &OpenAiChatGptOAuthConfig::default(), prompt, notify)
}

/// Default Anthropic Claude Pro/Max PKCE OAuth authorize URL.
const ANTHROPIC_OAUTH_AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
const ANTHROPIC_OAUTH_REDIRECT_URI: &str = "https://console.anthropic.com/oauth/code/callback";
const ANTHROPIC_OAUTH_SCOPE: &str = "org:create_api_key user:profile user:inference";

/// Runs the Anthropic Claude Pro/Max PKCE OAuth login flow against `token_url`.
pub fn anthropic_oauth_login_at(
    authorize_url: &str,
    token_url: &str,
    prompt: impl FnOnce() -> Result<String, String>,
    notify: impl FnOnce(&str) -> Result<(), String>,
) -> Result<Credential, String> {
    let client_id = aiden_pi_ai::auth::anthropic_client_id();
    let verifier = oauth_random_base64url();
    let challenge = oauth_pkce_challenge(&verifier);
    let mut authorize = url::Url::parse(authorize_url).map_err(|e| format!("Invalid authorize URL: {e}"))?;
    authorize
        .query_pairs_mut()
        .append_pair("code", "true")
        .append_pair("client_id", &client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", ANTHROPIC_OAUTH_REDIRECT_URI)
        .append_pair("scope", ANTHROPIC_OAUTH_SCOPE)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &verifier);
    notify(authorize.as_str())?;
    let raw_input = prompt()?;
    let trimmed = raw_input.trim();
    let (code, state) = match trimmed.split_once('#') {
        Some((c, s)) => (c.trim(), s.trim()),
        None => (trimmed, verifier.as_str()),
    };
    if code.is_empty() {
        return Err("Anthropic OAuth authorization code must not be empty.".to_owned());
    }
    let body = aiden_json::to_string(&aiden_json::json!({
        "grant_type": "authorization_code",
        "client_id": client_id,
        "code": code,
        "state": state,
        "redirect_uri": ANTHROPIC_OAUTH_REDIRECT_URI,
        "code_verifier": verifier,
    }));
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let response = agent
        .post(token_url)
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .send(body.as_bytes())
        .map_err(|e| format!("Anthropic OAuth token request failed: {e}"))?;
    let status = response.status().as_u16();
    let mut resp_body = response.into_body();
    let text = resp_body.read_to_string().map_err(|e| format!("Anthropic OAuth token response unreadable: {e}"))?;
    let parsed =
        aiden_pi_ai::auth::parse_refresh_response(token_url, status, &text, SystemClock::new().now_ms() as f64)?;
    let access = parsed
        .access
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Anthropic OAuth token response has invalid access_token".to_owned())?;
    let refresh = parsed
        .refresh
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Anthropic OAuth token response has invalid refresh_token".to_owned())?;
    Ok(oauth_credential(access, refresh, parsed.expires as i64))
}

/// Runs the Anthropic Claude Pro/Max PKCE OAuth login flow against the fixed Anthropic endpoints.
pub fn anthropic_oauth_login(
    prompt: impl FnOnce() -> Result<String, String>,
    notify: impl FnOnce(&str) -> Result<(), String>,
) -> Result<Credential, String> {
    anthropic_oauth_login_at(ANTHROPIC_OAUTH_AUTHORIZE_URL, aiden_pi_ai::auth::ANTHROPIC_TOKEN_URL, prompt, notify)
}

/// Returns whether `provider_id` advertises OAuth login in the pinned provider catalog.
pub fn provider_offers_oauth_login(provider_id: &str) -> bool {
    aiden_pi_ai::catalog::provider(provider_id).is_some_and(|p| p.oauth_login)
}

/// Maximum number of stacked `Content-Encoding` codings accepted by [`guarded_http_get`].
pub const MAX_CONTENT_ENCODING_LAYERS: usize = 3;

/// Performs an HTTP GET, rejecting excessive stacked `Content-Encoding` headers (anti-zip-bomb)
/// while leaving the transport healthy for subsequent valid gzip/plain requests.
pub fn guarded_http_get(url: &str) -> Result<String, String> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().http_status_as_error(false).accept_encoding("gzip").build().into();
    let response = agent.get(url).call().map_err(|e| e.to_string())?;
    let encoding_header = response.headers().get("content-encoding").and_then(|v| v.to_str().ok()).unwrap_or("");
    let layers: Vec<&str> = encoding_header.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    if layers.len() > MAX_CONTENT_ENCODING_LAYERS {
        return Err(format!("Excessive Content-Encoding layers: {}", layers.len()));
    }
    let mut body = response.into_body();
    let text = body.read_to_string().map_err(|e| e.to_string())?;
    Ok(text)
}

// ===========================================================================
// 4. Daemon turn custody state machine & turn owner (daemon-turn-lifecycle.ts)
// ===========================================================================

/// Preparation phase of a reserved lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeasePreparation {
    /// Async work (append/skill prep) has not settled yet.
    Pending,
    /// Async work settled; ready for handoff or clean release.
    Settled,
}

/// Custody state of one daemon chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonChatCustody {
    /// Live reservation counting against capacity.
    Lease {
        /// Whether preparation work settled.
        preparation: LeasePreparation,
    },
    /// Revoked reservation whose admitted async work still runs; blocks shutdown, takes no capacity.
    Settling,
    /// Active generation run until physical release completes.
    Generation,
}

/// State transition events for [`transition_daemon_chat`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonChatEvent {
    /// Reservation admitted.
    Reserved,
    /// Preparation settled.
    PreparationSettled,
    /// Lease revoked/released.
    LeaseRevoked,
    /// Generation registered synchronously during handoff.
    GenerationRegistered,
    /// Generation physically released.
    GenerationReleased,
}

/// Pure custody transition function (`transitionDaemonChat`).
pub fn transition_daemon_chat(custody: Option<DaemonChatCustody>, event: DaemonChatEvent) -> Option<DaemonChatCustody> {
    match event {
        DaemonChatEvent::Reserved => {
            Some(custody.unwrap_or(DaemonChatCustody::Lease { preparation: LeasePreparation::Pending }))
        }
        DaemonChatEvent::PreparationSettled => match custody {
            Some(DaemonChatCustody::Lease { .. }) => {
                Some(DaemonChatCustody::Lease { preparation: LeasePreparation::Settled })
            }
            Some(DaemonChatCustody::Settling) => None,
            other => other,
        },
        DaemonChatEvent::LeaseRevoked => match custody {
            Some(DaemonChatCustody::Lease { preparation: LeasePreparation::Settled }) => None,
            Some(DaemonChatCustody::Lease { preparation: LeasePreparation::Pending }) => {
                Some(DaemonChatCustody::Settling)
            }
            other => other,
        },
        DaemonChatEvent::GenerationRegistered => match custody {
            Some(DaemonChatCustody::Lease { preparation: LeasePreparation::Settled }) => {
                Some(DaemonChatCustody::Generation)
            }
            other => other,
        },
        DaemonChatEvent::GenerationReleased => match custody {
            Some(DaemonChatCustody::Generation) => None,
            other => other,
        },
    }
}

/// Live reservations and generations take capacity; settling work does not.
pub fn takes_daemon_capacity(custody: DaemonChatCustody) -> bool {
    !matches!(custody, DaemonChatCustody::Settling)
}

/// How a turn's answer ended up on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonGenerationPersistence {
    /// Nothing written yet.
    None,
    /// Completed reply saved.
    FinalSaved,
    /// Partial answer saved on failure/cancellation.
    PartialSaved,
    /// Partial answer failed to save.
    PartialLost,
}

/// A handle to a running generation tracked by [`DaemonTurnOwner`].
pub trait ManagedRun: Send + Sync + 'static {
    /// Unique stream identifier.
    fn stream_id(&self) -> &str;
    /// Owner document identifier.
    fn owner_id(&self) -> &str;
    /// Unique pointer-level identity tag to ignore stale releases.
    fn instance_id(&self) -> u64;
    /// Resolves when physical release completes.
    fn wait_settled(&self) -> BoxFut<'_, ()>;
}

/// Live generation entry with cancellation origin, persistence tracking, and settlement signal.
pub struct DaemonGenerationRun {
    instance_id: u64,
    /// Stream id.
    pub stream_id: String,
    /// Owner document id.
    pub owner_id: String,
    /// Optional workspace id.
    pub workspace_id: Option<String>,
    /// Cancellation token for this run.
    pub cancel: CancellationToken,
    /// Active provider HTTP abort handle (if any).
    abort_handle: Mutex<Option<AbortHandle>>,
    /// First stop's cancellation origin (`user_stop`, `chat_deletion`, `application_shutdown`).
    cancellation_origin: Mutex<Option<String>>,
    /// Persistence state.
    persistence: Mutex<DaemonGenerationPersistence>,
    settled: AtomicBool,
    settled_notify: Notify,
}

static NEXT_RUN_INSTANCE: AtomicU64 = AtomicU64::new(1);

impl DaemonGenerationRun {
    /// Creates a new generation run entry.
    pub fn new(stream_id: impl Into<String>, owner_id: impl Into<String>, workspace_id: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            instance_id: NEXT_RUN_INSTANCE.fetch_add(1, Ordering::SeqCst),
            stream_id: stream_id.into(),
            owner_id: owner_id.into(),
            workspace_id,
            cancel: CancellationToken::new(),
            abort_handle: Mutex::new(None),
            cancellation_origin: Mutex::new(None),
            persistence: Mutex::new(DaemonGenerationPersistence::None),
            settled: AtomicBool::new(false),
            settled_notify: Notify::new(),
        })
    }

    /// Whether a stop has been requested.
    pub fn stop_requested(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Binds the current HTTP stream's `AbortHandle`.
    pub fn set_abort_handle(&self, handle: Option<AbortHandle>) {
        let already = self.stop_requested();
        if already && let Some(h) = &handle {
            h.abort();
        }
        *lock(&self.abort_handle) = handle;
    }

    /// Records the first cancellation origin and withdraws authority immediately.
    pub fn request_stop(&self, origin: Option<&str>) {
        if let Some(orig) = origin
            && !self.stop_requested()
        {
            let mut guard = lock(&self.cancellation_origin);
            if guard.is_none() {
                *guard = Some(orig.to_owned());
            }
        }
        self.cancel.cancel();
        if let Some(handle) = lock(&self.abort_handle).as_ref() {
            handle.abort();
        }
    }

    /// First recorded cancellation origin, if any.
    pub fn cancellation_origin(&self) -> Option<String> {
        lock(&self.cancellation_origin).clone()
    }

    /// Current persistence state.
    pub fn persistence(&self) -> DaemonGenerationPersistence {
        *lock(&self.persistence)
    }

    /// Updates persistence state.
    pub fn set_persistence(&self, state: DaemonGenerationPersistence) {
        *lock(&self.persistence) = state;
    }

    /// Marks physical release complete and wakes every `wait_for_idle` waiter.
    pub fn mark_released(&self) {
        self.settled.store(true, Ordering::SeqCst);
        self.settled_notify.notify_waiters();
    }
}

impl ManagedRun for DaemonGenerationRun {
    fn stream_id(&self) -> &str {
        &self.stream_id
    }

    fn owner_id(&self) -> &str {
        &self.owner_id
    }

    fn instance_id(&self) -> u64 {
        self.instance_id
    }

    fn wait_settled(&self) -> BoxFut<'_, ()> {
        Box::pin(async move {
            loop {
                let notified = self.settled_notify.notified();
                if self.settled.load(Ordering::SeqCst) {
                    return;
                }
                notified.await;
            }
        })
    }
}

/// Lease wrapper returned by [`DaemonTurnOwner::begin`] so `settle_async_work` and `release`
/// drive the owner's custody transitions identically to TS `DaemonTurnOwner`.
#[derive(Clone)]
pub struct DaemonTurnLease {
    inner: ChatTurnLease,
    on_settle: Arc<dyn Fn() + Send + Sync>,
}

impl DaemonTurnLease {
    /// Reserves an append payload on the underlying `ChatTurnLease`.
    pub fn reserve_append_payload(&self, bytes: f64) -> Result<(), String> {
        self.inner.reserve_append_payload(bytes).map_err(|e| e.to_string())
    }

    /// Settles async preparation work and commits `PreparationSettled` to custody.
    pub fn settle_async_work(&self) {
        self.inner.settle_async_work(false).ok();
        (self.on_settle)();
    }

    /// Releases the reservation and commits `LeaseRevoked` via the lease callback.
    pub fn release(&self) {
        self.inner.release().ok();
    }

    /// Chat id.
    pub fn chat_id(&self) -> &str {
        self.inner.chat_id()
    }

    /// Turn id.
    pub fn turn_id(&self) -> &str {
        self.inner.turn_id()
    }

    /// Owner id.
    pub fn owner_id(&self) -> &str {
        self.inner.owner_id()
    }
}

struct OwnerChatEntry<R> {
    entry_id: u64,
    custody: DaemonChatCustody,
    run: Option<Arc<R>>,
}

struct OwnerState<R> {
    chats: HashMap<String, OwnerChatEntry<R>>,
    accepting: bool,
    next_entry_id: u64,
}

/// Single writer of daemon chat custody (`DaemonTurnOwner`).
pub struct DaemonTurnOwner<R: ManagedRun> {
    admission: ChatTurnAdmission,
    is_deleting: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    max_chats: usize,
    state: Arc<Mutex<OwnerState<R>>>,
    idle_notify: Arc<Notify>,
}

impl<R: ManagedRun> DaemonTurnOwner<R> {
    /// Creates a new turn owner with `max_chats` capacity (defaults to 3 when `None`).
    pub fn new(
        admission: ChatTurnAdmission,
        is_deleting: Arc<dyn Fn(&str) -> bool + Send + Sync>,
        max_chats: Option<usize>,
    ) -> Self {
        Self {
            admission,
            is_deleting,
            max_chats: max_chats.unwrap_or(3),
            state: Arc::new(Mutex::new(OwnerState { chats: HashMap::new(), accepting: true, next_entry_id: 1 })),
            idle_notify: Arc::new(Notify::new()),
        }
    }

    /// Whether new turns are admitted.
    pub fn accepting(&self) -> bool {
        lock(&self.state).accepting
    }

    /// Whether `chat_id` has any custody (lease, settling, or generation).
    pub fn is_busy(&self, chat_id: &str) -> bool {
        lock(&self.state).chats.contains_key(chat_id)
    }

    /// Current registered run for `chat_id`, if any.
    pub fn run(&self, chat_id: &str) -> Option<Arc<R>> {
        lock(&self.state).chats.get(chat_id).and_then(|e| e.run.clone())
    }

    /// Finds the first run matching `predicate`.
    pub fn find_run(&self, predicate: impl Fn(&R) -> bool) -> Option<(String, Arc<R>)> {
        let guard = lock(&self.state);
        for (chat_id, entry) in &guard.chats {
            if let Some(run) = &entry.run
                && predicate(run)
            {
                return Some((chat_id.clone(), Arc::clone(run)));
            }
        }
        None
    }

    fn commit_for(
        state: &Mutex<OwnerState<R>>,
        idle_notify: &Notify,
        chat_id: &str,
        entry_id: u64,
        event: DaemonChatEvent,
    ) {
        let mut guard = lock(state);
        let Some(entry) = guard.chats.get_mut(chat_id) else {
            return;
        };
        if entry.entry_id != entry_id {
            return;
        }
        if let Some(next) = transition_daemon_chat(Some(entry.custody), event) {
            entry.custody = next;
        } else {
            guard.chats.remove(chat_id);
            drop(guard);
            idle_notify.notify_waiters();
        }
    }

    /// Reserves a turn slot for `chat_id`. Returns `None` if closed, deleting, busy, or at capacity.
    pub fn begin(&self, chat_id: &str, turn_id: &str, owner_id: &str) -> Option<DaemonTurnLease> {
        let has_running = {
            let guard = lock(&self.state);
            if !guard.accepting || (self.is_deleting)(chat_id) {
                return None;
            }
            let held = guard.chats.values().filter(|e| takes_daemon_capacity(e.custody)).count();
            if held >= self.max_chats {
                return None;
            }
            guard.chats.get(chat_id).and_then(|e| e.run.as_ref()).is_some()
        };

        let lease = self.admission.try_begin(chat_id, turn_id, owner_id, has_running)?;
        let entry_id = {
            let mut guard = lock(&self.state);
            let id = guard.next_entry_id;
            guard.next_entry_id += 1;
            let custody = transition_daemon_chat(None, DaemonChatEvent::Reserved)?;
            guard.chats.insert(chat_id.to_owned(), OwnerChatEntry { entry_id: id, custody, run: None });
            id
        };

        let state_rel = Arc::clone(&self.state);
        let notify_rel = Arc::clone(&self.idle_notify);
        let chat_rel = chat_id.to_owned();
        lease
            .on_released(move || {
                Self::commit_for(&state_rel, &notify_rel, &chat_rel, entry_id, DaemonChatEvent::LeaseRevoked);
                Ok(())
            })
            .ok();

        let state_set = Arc::clone(&self.state);
        let notify_set = Arc::clone(&self.idle_notify);
        let chat_set = chat_id.to_owned();
        let on_settle = Arc::new(move || {
            Self::commit_for(&state_set, &notify_set, &chat_set, entry_id, DaemonChatEvent::PreparationSettled);
            notify_set.notify_waiters();
        });

        Some(DaemonTurnLease { inner: lease, on_settle })
    }

    /// Synchronously hands off a settled lease to `run`, running `register` inside the transition.
    pub fn handoff<E: Send + 'static>(
        &self,
        chat_id: &str,
        turn_id: &str,
        owner_id: &str,
        run: Arc<R>,
        register: impl FnOnce() -> Result<(), E>,
    ) -> Result<bool, E> {
        let state = Arc::clone(&self.state);
        let chat_owned = chat_id.to_owned();
        let outcome = self.admission.handoff(chat_id, turn_id, owner_id, |_, _| -> Result<(), E> {
            {
                let mut guard = lock(&state);
                if let Some(entry) = guard.chats.get_mut(&chat_owned)
                    && let Some(next) =
                        transition_daemon_chat(Some(entry.custody), DaemonChatEvent::GenerationRegistered)
                {
                    entry.custody = next;
                    entry.run = Some(Arc::clone(&run));
                }
            }
            register()
        });
        match outcome {
            Ok(ok) => Ok(ok),
            Err(aiden_chat_orchestration::admission::HandoffFailure::Turn(_)) => Ok(false),
            Err(aiden_chat_orchestration::admission::HandoffFailure::Registration(e)) => Err(e),
        }
    }

    /// Releases custody once `run` has physically released. Stale runs return `false`.
    pub fn release(&self, chat_id: &str, run: &Arc<R>) -> bool {
        let mut guard = lock(&self.state);
        let Some(entry) = guard.chats.get_mut(chat_id) else {
            return false;
        };
        if entry.run.as_ref().map(|r| r.instance_id()) != Some(run.instance_id()) {
            return false;
        }
        if let Some(next) = transition_daemon_chat(Some(entry.custody), DaemonChatEvent::GenerationReleased) {
            entry.custody = next;
        } else {
            guard.chats.remove(chat_id);
        }
        drop(guard);
        self.idle_notify.notify_waiters();
        true
    }

    /// Waits until `chat_id` is completely idle (across lease -> handoff -> generation settlement).
    pub async fn wait_for_idle(&self, chat_id: &str) {
        loop {
            let notified = self.idle_notify.notified();
            let running = {
                let guard = lock(&self.state);
                match guard.chats.get(chat_id) {
                    None => return,
                    Some(entry) => entry.run.clone(),
                }
            };
            if let Some(run) = running {
                run.wait_settled().await;
            } else {
                notified.await;
            }
        }
    }

    /// Closes intake and returns every chat id still held (leases, settling, and generations).
    pub fn close_intake(&self) -> Vec<String> {
        let mut guard = lock(&self.state);
        guard.accepting = false;
        guard.chats.keys().cloned().collect()
    }
}

// ===========================================================================
// 5. Daemon tool approvals (daemon-approvals.ts)
// ===========================================================================

/// Journal decision recorded when a raised approval prompt ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonApprovalDecision {
    /// Owner or host allowed the tool call.
    Allow,
    /// Owner or host denied the tool call.
    Deny,
    /// Approval prompt timed out.
    Expired,
    /// Run stopped, publish failed, or attention raised threw.
    Cancelled,
}

impl DaemonApprovalDecision {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Descriptor passed to [`DaemonApprovals::request`].
#[derive(Debug, Clone)]
pub struct DaemonApprovalDescriptor {
    /// Stream id.
    pub stream_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// Human-readable summary shown on the phone.
    pub summary: String,
}

/// Callback invoked when a tool approval prompt is raised.
pub type ApprovalRaisedCallback = Arc<dyn Fn(&ToolApprovalPrompt) -> Result<(), String> + Send + Sync>;

/// Callback invoked at most once when a raised tool approval prompt resolves.
pub type ApprovalResolvedCallback = Arc<dyn Fn(&str, DaemonApprovalDecision) + Send + Sync>;

type ApprovalPublishCallback = Box<dyn Fn(&ToolApprovalPrompt) -> Result<(), String> + Send + Sync>;

/// Callback options for [`DaemonApprovals`].
pub struct DaemonApprovalsOptions {
    /// Called when a prompt is about to reach its owner; may return `Err` to simulate a throwing attention listener.
    pub raised: ApprovalRaisedCallback,
    /// Called at most once per raised prompt with its terminal decision.
    pub resolved: ApprovalResolvedCallback,
    /// Expiry duration in milliseconds (defaults to 300_000).
    pub expiry_ms: u64,
}

struct OpenApprovalPrompt {
    publish: ApprovalPublishCallback,
    expired: Arc<AtomicBool>,
    raised: AtomicBool,
    reported: AtomicBool,
}

/// Daemon tool approvals on top of `aiden_approvals::coordinator::ToolApprovalCoordinator`.
pub struct DaemonApprovals {
    coordinator: Arc<ToolApprovalCoordinator>,
    open: Arc<Mutex<HashMap<String, Arc<OpenApprovalPrompt>>>>,
    resolved: ApprovalResolvedCallback,
    expiry_ms: u64,
}

impl DaemonApprovals {
    /// Creates a new approvals coordinator.
    pub fn new(options: DaemonApprovalsOptions) -> Self {
        let open: Arc<Mutex<HashMap<String, Arc<OpenApprovalPrompt>>>> = Arc::default();
        let open_pub = Arc::clone(&open);
        let raised_cb = Arc::clone(&options.raised);
        let open_with = Arc::clone(&open);
        let resolved_with = Arc::clone(&options.resolved);
        let coordinator = Arc::new(ToolApprovalCoordinator::new(
            Box::new(move |prompt| {
                let entry = lock(&open_pub).get(&prompt.approval_id).cloned();
                if let Some(ref e) = entry {
                    // Marked first: a `raised` that fails may already have mutated attention.
                    e.raised.store(true, Ordering::SeqCst);
                }
                raised_cb(prompt)?;
                if let Some(ref e) = entry {
                    (e.publish)(prompt)?;
                }
                Ok(())
            }),
            Some(Box::new(move |approval_id, outcome| {
                let entry = lock(&open_with).get(approval_id).cloned();
                Self::report_once(approval_id, outcome, entry.as_deref(), &resolved_with);
                Ok(())
            })),
            None,
            None,
        ));
        Self { coordinator, open, resolved: options.resolved, expiry_ms: options.expiry_ms }
    }

    fn decision_for(outcome: ApprovalOutcome, prompt: Option<&OpenApprovalPrompt>) -> DaemonApprovalDecision {
        match outcome {
            ApprovalOutcome::Allowed => DaemonApprovalDecision::Allow,
            ApprovalOutcome::Denied => DaemonApprovalDecision::Deny,
            _ => {
                if prompt.is_some_and(|p| p.expired.load(Ordering::SeqCst)) {
                    DaemonApprovalDecision::Expired
                } else {
                    DaemonApprovalDecision::Cancelled
                }
            }
        }
    }

    fn report_once(
        approval_id: &str,
        outcome: ApprovalOutcome,
        prompt: Option<&OpenApprovalPrompt>,
        resolved: &ApprovalResolvedCallback,
    ) {
        let Some(entry) = prompt else { return };
        if !entry.raised.load(Ordering::SeqCst) {
            return;
        }
        if entry.reported.swap(true, Ordering::SeqCst) {
            return;
        }
        resolved(approval_id, Self::decision_for(outcome, Some(entry)));
    }

    /// Requests approval, waiting asynchronously for answer, cancellation, or expiry.
    pub async fn request(
        &self,
        descriptor: DaemonApprovalDescriptor,
        cancel: CancellationToken,
        owner_id: &str,
        publish: impl Fn(&ToolApprovalPrompt) -> Result<(), String> + Send + Sync + 'static,
    ) -> ApprovalOutcome {
        let approval_id = format!("approval_{}", uuid::Uuid::new_v4());
        let expired = Arc::new(AtomicBool::new(false));
        let entry = Arc::new(OpenApprovalPrompt {
            publish: Box::new(publish),
            expired: Arc::clone(&expired),
            raised: AtomicBool::new(false),
            reported: AtomicBool::new(false),
        });
        lock(&self.open).insert(approval_id.clone(), Arc::clone(&entry));

        let combined_signal = ApprovalAbortSignal::new();
        if cancel.is_cancelled() {
            combined_signal.abort();
        }
        let sig_cancel = combined_signal.clone();
        let cancel_watch = cancel.clone();
        let cancel_task = tokio::spawn(async move {
            cancel_watch.cancelled().await;
            sig_cancel.abort();
        });

        let sig_exp = combined_signal.clone();
        let exp_flag = Arc::clone(&expired);
        let expiry_ms = self.expiry_ms;
        let expiry_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(expiry_ms)).await;
            exp_flag.store(true, Ordering::SeqCst);
            sig_exp.abort();
        });

        let req = ApprovalRequest {
            approval_id: Some(approval_id.clone()),
            stream_id: descriptor.stream_id,
            tool_call_id: descriptor.tool_call_id,
            tool_name: descriptor.tool_name,
            summary: descriptor.summary,
            details: None,
            preview: None,
            reading: None,
            scopes: None,
            auto_would_judge: false,
            effect: None,
        };
        let approval = self.coordinator.request(req, Some(combined_signal), Some(owner_id.to_owned()));
        let outcome =
            tokio::task::spawn_blocking(move || approval.wait()).await.unwrap_or(ApprovalOutcome::Unavailable);

        cancel_task.abort();
        expiry_task.abort();

        // Catch re-entrant or throwing publish outcomes that the coordinator's withdraw callback did not fire for.
        Self::report_once(&approval_id, outcome, Some(&entry), &self.resolved);
        lock(&self.open).remove(&approval_id);
        outcome
    }

    /// Owner-scoped approval answer.
    pub fn approve(&self, approval_id: &str, decision: DaemonApprovalDecision, owner_id: &str) -> bool {
        let allow = matches!(decision, DaemonApprovalDecision::Allow);
        self.coordinator.decide(approval_id, allow, Some(owner_id), None)
    }

    /// Host-scoped approval answer (paired desktop holding `runs:control`).
    pub fn approve_as_host(&self, approval_id: &str, decision: DaemonApprovalDecision) -> bool {
        let allow = matches!(decision, DaemonApprovalDecision::Allow);
        self.coordinator.decide_as_host(approval_id, allow, None, true)
    }
}

// ===========================================================================
// 6. Session settings, Codex transport & cache warming (daemon-session-settings.ts)
// ===========================================================================

/// Pi prompt-cache warming mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheWarmingMode {
    /// No warming.
    Off,
    /// Warm only while a reply streams.
    Streaming,
    /// Pi's default: keep warming between turns.
    Idle,
}

impl CacheWarmingMode {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Streaming => "streaming",
            Self::Idle => "idle",
        }
    }
}

/// Codex transport mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexTransport {
    /// Pi default (`auto`).
    Auto,
    /// Plain full-request WebSocket (`websocket`).
    Websocket,
    /// Pi `websocket-cached`.
    WebsocketCached,
    /// HTTP Server-Sent Events (`sse`).
    Sse,
}

impl CodexTransport {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Websocket => "websocket",
            Self::WebsocketCached => "websocket-cached",
            Self::Sse => "sse",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(Self::Auto),
            "websocket" => Some(Self::Websocket),
            "websocket-cached" => Some(Self::WebsocketCached),
            "sse" => Some(Self::Sse),
            _ => None,
        }
    }
}

/// Options for [`daemon_settings_manager`].
#[derive(Debug, Clone, Copy, Default)]
pub struct DaemonSessionWarming {
    /// A person is waiting on this turn (`chat`, not `scheduled`/`telegram`/Bot).
    pub attended: bool,
    /// Turn requests ask for 1h prompt cache retention.
    pub long_retention: bool,
}

fn profile_bool_switch(agent_dir: &Path, key: &str) -> bool {
    let Ok(Some(Value::Object(obj))) = read_json_optional(&aiden_settings_path(agent_dir)) else {
        return false;
    };
    obj.get(key).and_then(Value::as_bool) == Some(true)
}

/// Whether `<agentDir>/aiden.json` enables `cacheWarmingEnabled`.
pub fn profile_warms_caches(agent_dir: &Path) -> bool {
    profile_bool_switch(agent_dir, "cacheWarmingEnabled")
}

/// Whether `<agentDir>/aiden.json` enables `longPromptCacheRetention`.
pub fn profile_keeps_long_prompt_cache(agent_dir: &Path) -> bool {
    profile_bool_switch(agent_dir, "longPromptCacheRetention")
}

fn no_proxy_matches(host: &str, no_proxy: &str) -> bool {
    let host_lower = host.to_ascii_lowercase();
    for raw in no_proxy.split(',') {
        let entry = raw.trim().to_ascii_lowercase();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" {
            return true;
        }
        let pattern = entry.trim_start_matches('.');
        if host_lower == pattern || host_lower.ends_with(&format!(".{pattern}")) {
            return true;
        }
    }
    false
}

/// Determines whether HTTP requests to `chatgpt.com` would use a proxy (`NO_PROXY` honored).
pub fn codex_proxy_configured(env: &EnvSnapshot) -> bool {
    let proxy = env
        .get("HTTPS_PROXY")
        .or_else(|| env.get("https_proxy"))
        .or_else(|| env.get("ALL_PROXY"))
        .or_else(|| env.get("all_proxy"))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if proxy.is_none() {
        return false;
    }
    let no_proxy = env.get("NO_PROXY").or_else(|| env.get("no_proxy")).unwrap_or("");
    !no_proxy_matches("chatgpt.com", no_proxy)
}

/// `inProcessCodexTransport`: `"websocket"` unless `"sse"` was requested or a proxy applies.
pub fn in_process_codex_transport(requested: Option<CodexTransport>, env: &EnvSnapshot) -> CodexTransport {
    if requested == Some(CodexTransport::Sse) {
        return CodexTransport::Sse;
    }
    if codex_proxy_configured(env) { CodexTransport::Sse } else { CodexTransport::Websocket }
}

/// Settings manager mirroring Pi's `SettingsManager` with Aiden's untrusted-project and warming overrides.
#[derive(Debug, Clone)]
pub struct DaemonSettingsManager {
    cache_warming: CacheWarmingMode,
    transport: CodexTransport,
    packages: Vec<String>,
    keep_recent_tokens: u64,
}

impl DaemonSettingsManager {
    /// Pi's own default `SettingsManager.create(cwd, agentDir)` (warms `"idle"`, transport `"auto"`).
    pub fn pi_default(cwd: &Path, agent_dir: &Path) -> Self {
        let agent_settings = read_json_optional(&agent_dir.join("settings.json")).ok().flatten();
        let transport = agent_settings
            .as_ref()
            .and_then(|v| v.get("transport"))
            .and_then(Value::as_str)
            .and_then(CodexTransport::parse)
            .unwrap_or(CodexTransport::Auto);
        let cache_warming = agent_settings
            .as_ref()
            .and_then(|v| v.get("cacheWarming"))
            .and_then(Value::as_str)
            .map(|s| match s {
                "off" => CacheWarmingMode::Off,
                "streaming" => CacheWarmingMode::Streaming,
                _ => CacheWarmingMode::Idle,
            })
            .unwrap_or(CacheWarmingMode::Idle);
        let keep_recent_tokens = agent_settings
            .as_ref()
            .and_then(|v| v.get("compaction"))
            .and_then(|c| c.get("keepRecentTokens"))
            .and_then(Value::as_f64)
            .map(|n| n as u64)
            .unwrap_or(20_000);
        let _ = cwd;
        Self { cache_warming, transport, packages: Vec::new(), keep_recent_tokens }
    }

    /// Effective cache warming mode.
    pub fn get_cache_warming_mode(&self) -> CacheWarmingMode {
        self.cache_warming
    }

    /// Effective Codex transport.
    pub fn get_transport(&self) -> CodexTransport {
        self.transport
    }

    /// Configured extension packages (project `.aiden/settings.json` is never trusted).
    pub fn get_packages(&self) -> &[String] {
        &self.packages
    }

    /// `compaction.keepRecentTokens`.
    pub fn keep_recent_tokens(&self) -> u64 {
        self.keep_recent_tokens
    }
}

/// `daemonSettingsManager(cwd, agentDir, warming)` (`projectTrusted: false`).
pub fn daemon_settings_manager(
    cwd: &Path,
    agent_dir: &Path,
    warming: DaemonSessionWarming,
    env: &EnvSnapshot,
) -> DaemonSettingsManager {
    let base = DaemonSettingsManager::pi_default(cwd, agent_dir);
    let mode = if warming.attended && !warming.long_retention && profile_warms_caches(agent_dir) {
        CacheWarmingMode::Streaming
    } else {
        CacheWarmingMode::Off
    };
    let transport = in_process_codex_transport(Some(base.transport), env);
    // Project `.aiden/settings.json` packages are never loaded (`projectTrusted: false`).
    DaemonSettingsManager {
        cache_warming: mode,
        transport,
        packages: Vec::new(),
        keep_recent_tokens: base.keep_recent_tokens,
    }
}

/// `subagentWorkerSettingsManager(cwd, agentDir)`: never warms, always SSE, never trusts workspace packages.
pub fn subagent_worker_settings_manager(cwd: &Path, agent_dir: &Path, env: &EnvSnapshot) -> DaemonSettingsManager {
    let mut settings = daemon_settings_manager(cwd, agent_dir, DaemonSessionWarming::default(), env);
    settings.transport = CodexTransport::Sse;
    settings
}

/// Pi's warming delay: 90% of TTL while keeping at least 10s of margin.
pub fn get_cache_warming_delay_ms(ttl_ms: u64) -> Option<u64> {
    if ttl_ms <= 10_000 {
        return None;
    }
    let ninety = (ttl_ms as f64 * 0.9).floor() as u64;
    let margin = ttl_ms.saturating_sub(10_000);
    Some(ninety.min(margin).max(1))
}

/// Maximum number of idle refreshes per settled chat (`IDLE_WARM_LIMIT`).
pub const IDLE_WARM_LIMIT: usize = 3;
/// Minimum expected dollar savings to justify a cache warming refresh.
pub const CACHE_WARMING_MINIMUM_EXPECTED_SAVINGS: f64 = 0.05;
/// Continuation probability while a chat is idle.
pub const CACHE_WARMING_IDLE_CONTINUATION_PROBABILITY: f64 = 0.15;

/// Evaluates whether refreshing a prompt of `prompt_tokens` pays off for `model` in streaming (`idle = false`) or idle (`idle = true`) phase.
pub fn cache_warming_pays(cost: &ModelCost, prompt_tokens: u64, idle: bool) -> bool {
    if prompt_tokens == 0 {
        return false;
    }
    let tokens = prompt_tokens as f64;
    let hit_cost = tokens * cost.cache_read / 1_000_000.0;
    let miss_rate = if cost.cache_write > 0.0 { cost.cache_write } else { cost.input };
    let miss_total = tokens * miss_rate / 1_000_000.0;
    let warm_cost = hit_cost + cost.output / 1_000_000.0;
    let miss_cost = (miss_total - hit_cost).max(0.0);
    let prob = if idle { CACHE_WARMING_IDLE_CONTINUATION_PROBABILITY } else { 1.0 };
    let expected_savings = prob * miss_cost - warm_cost;
    expected_savings >= CACHE_WARMING_MINIMUM_EXPECTED_SAVINGS
}

// ===========================================================================
// 7. Canonical workspace identity, AGENTS.md, ModelRuntime authority & Advisor
// ===========================================================================

/// Pinned canonical directory identity (`CanonicalDirectoryIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalDirectoryIdentity {
    /// Original lexical path.
    pub lexical_path: PathBuf,
    /// Canonical path resolved via `canonicalize`.
    pub canonical_path: PathBuf,
    /// Filesystem device id.
    pub device: u64,
    /// Directory inode.
    pub inode: u64,
}

/// Captures canonical directory identity, rejecting symlinks and (when required) non-canonical paths.
pub fn capture_canonical_directory_identity(
    folder_path: &Path,
    require_canonical_path: bool,
) -> Result<CanonicalDirectoryIdentity, String> {
    let link_meta = fs::symlink_metadata(folder_path)
        .map_err(|_| "Workspace folder must be a canonical directory, not a symbolic link.".to_owned())?;
    if !link_meta.is_dir() || link_meta.file_type().is_symlink() {
        return Err("Workspace folder must be a canonical directory, not a symbolic link.".to_owned());
    }
    let canonical =
        fs::canonicalize(folder_path).map_err(|_| "Workspace folder must match its canonical path.".to_owned())?;
    if require_canonical_path && canonical != folder_path {
        return Err("Workspace folder must match its canonical path.".to_owned());
    }
    let meta = fs::metadata(&canonical).map_err(|_| "Workspace folder is not a directory.".to_owned())?;
    if !meta.is_dir() {
        return Err("Workspace folder is not a directory.".to_owned());
    }
    Ok(CanonicalDirectoryIdentity {
        lexical_path: folder_path.to_path_buf(),
        canonical_path: canonical,
        device: meta.dev(),
        inode: meta.ino(),
    })
}

/// Verifies that `expected`'s lexical path still resolves to the exact same canonical directory, device, and inode.
pub fn assert_canonical_directory_identity(expected: &CanonicalDirectoryIdentity) -> Result<(), String> {
    let err = || "Workspace folder identity changed. Start a new response.".to_owned();
    let link_meta = fs::symlink_metadata(&expected.lexical_path).map_err(|_| err())?;
    if !link_meta.is_dir() || link_meta.file_type().is_symlink() {
        return Err(err());
    }
    let canonical = fs::canonicalize(&expected.lexical_path).map_err(|_| err())?;
    let meta = fs::metadata(&canonical).map_err(|_| err())?;
    if !meta.is_dir()
        || canonical != expected.canonical_path
        || meta.dev() != expected.device
        || meta.ino() != expected.inode
    {
        return Err(err());
    }
    Ok(())
}

/// Reads `<root>/AGENTS.md` strictly as a regular file with `nlink == 1` (no symlinks, no hard links).
/// Returns `Ok(None)` when `AGENTS.md` does not exist.
pub fn read_cli_agents_instructions(root: &CanonicalDirectoryIdentity) -> Result<Option<String>, String> {
    assert_canonical_directory_identity(root)
        .map_err(|_| "AGENTS instruction root changed. Start a new response.".to_owned())?;
    let file_path = root.canonical_path.join("AGENTS.md");
    let link_meta = match fs::symlink_metadata(&file_path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.to_string()),
    };
    if !link_meta.file_type().is_file() || link_meta.file_type().is_symlink() || link_meta.nlink() != 1 {
        return Err("AGENTS.md must be a regular file with exactly one link, not a symbolic or hard link.".to_owned());
    }
    let mut file = OpenOptions::new().read(true).custom_flags(libc_o_nofollow()).open(&file_path).map_err(|_| {
        "AGENTS.md must be a regular file with exactly one link, not a symbolic or hard link.".to_owned()
    })?;
    let fd_meta = file.metadata().map_err(|e| e.to_string())?;
    if !fd_meta.is_file()
        || fd_meta.nlink() != 1
        || fd_meta.dev() != link_meta.dev()
        || fd_meta.ino() != link_meta.ino()
    {
        return Err("AGENTS.md must be a regular file with exactly one link, not a symbolic or hard link.".to_owned());
    }
    let mut buf = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(AGENTS_INSTRUCTION_READ_BYTES)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    assert_canonical_directory_identity(root)
        .map_err(|_| "AGENTS instruction root changed. Start a new response.".to_owned())?;
    String::from_utf8(buf).map(Some).map_err(|e| format!("AGENTS.md is not valid UTF-8: {e}"))
}

fn libc_o_nofollow() -> i32 {
    #[cfg(target_os = "macos")]
    {
        0x0100
    }
    #[cfg(target_os = "linux")]
    {
        0x20000
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        0
    }
}

/// Authority check closure bound onto a [`CliModelRuntime`] or session.
pub type CliAuthorityCheck = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Provider registration inside [`CliModelRuntime`].
#[derive(Clone)]
pub struct CliRegisteredProvider {
    /// Provider id (e.g. `"anthropic"`, `"openai"`, `"google"`, `"opencode-go"`, `"cli-test"`).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Default API protocol.
    pub api: String,
    /// Base URL.
    pub base_url: String,
    /// API key.
    pub api_key: Option<String>,
    /// Whether this provider supports explicit remote catalog refresh (never auto-fetched).
    pub can_refresh_models: bool,
    /// Registered models.
    pub models: Vec<Model>,
}

/// Credential resolution port for [`CliModelRuntime`] (`getAuth` boundary).
pub trait ProviderAuthPort: Send + Sync {
    /// Resolves the bearer/API key for `provider_id`, given any statically configured key.
    fn resolve_api_key(&self, provider_id: &str, configured_key: Option<&str>) -> Result<Option<String>, String>;

    /// Offline check for whether `provider_id` has credentials configured (never performs network I/O).
    fn has_credentials(&self, provider_id: &str, configured_key: Option<&str>) -> bool {
        self.resolve_api_key(provider_id, configured_key).ok().flatten().is_some()
    }
}

/// Default credential resolver returning the provider's configured key without network calls.
pub struct StaticProviderAuth;

impl ProviderAuthPort for StaticProviderAuth {
    fn resolve_api_key(&self, _provider_id: &str, configured_key: Option<&str>) -> Result<Option<String>, String> {
        Ok(configured_key.map(str::to_owned))
    }
}

/// Refresh OAuth credentials when they are within 60 seconds of expiry (or already expired).
const OAUTH_REFRESH_LEAD_MS: f64 = 60_000.0;

fn extract_credential_secret(cred: &Value) -> Option<String> {
    let obj = cred.as_object()?;
    match obj.get("type").and_then(Value::as_str) {
        Some("api_key") => obj.get("key").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned),
        Some("oauth") => obj.get("access").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned),
        _ => None,
    }
}

fn oauth_needs_refresh(cred: &Value, now_ms: f64) -> bool {
    let Some(obj) = cred.as_object() else {
        return false;
    };
    if obj.get("type").and_then(Value::as_str) != Some("oauth") {
        return false;
    }
    let Some(expires) = obj.get("expires").and_then(Value::as_f64) else {
        return false;
    };
    !expires.is_finite() || expires <= now_ms + OAUTH_REFRESH_LEAD_MS
}

fn decrypt_cli_credential_entry(agent_dir: &Path, entry: &Value) -> Result<Value, String> {
    let b64 = entry
        .get("ciphertext")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Provider credential store contains an invalid entry.".to_owned())?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|_| "Provider credential ciphertext is not valid base64.".to_owned())?;
    if raw.len() < 28 {
        return Err("Provider credential ciphertext is truncated.".to_owned());
    }
    let key_file = agent_dir.join("credentials").join("wrapping-key");
    let key_bytes = fs::read(&key_file)
        .map_err(|e| format!("Failed to read credential wrapping key {}: {e}", key_file.display()))?;
    let key: [u8; 32] = key_bytes.try_into().map_err(|_| "Invalid credential wrapping key length.".to_owned())?;
    let nonce: [u8; 12] = raw[0..12].try_into().map_err(|_| "Invalid ciphertext nonce.".to_owned())?;
    let tag: [u8; 16] = raw[12..28].try_into().map_err(|_| "Invalid ciphertext tag.".to_owned())?;
    let body = &raw[28..];
    let plain = open_aes_gcm(&key, &nonce, body, &tag, b"").map_err(|e| format!("Decryption failed: {e}"))?;
    let text = String::from_utf8(plain).map_err(|e| format!("Invalid UTF-8 credential plaintext: {e}"))?;
    aiden_json::parse(&text).map_err(|e| format!("Invalid JSON credential plaintext: {e}"))
}

fn encrypt_cli_credential_entry(agent_dir: &Path, cred: &Value) -> Result<Value, String> {
    let key_file = agent_dir.join("credentials").join("wrapping-key");
    let key_bytes = fs::read(&key_file)
        .map_err(|e| format!("Failed to read credential wrapping key {}: {e}", key_file.display()))?;
    let key: [u8; 32] = key_bytes.try_into().map_err(|_| "Invalid credential wrapping key length.".to_owned())?;
    let nonce_vec = OsRandom.bytes(12).map_err(|e| e.to_string())?;
    let nonce: [u8; 12] = nonce_vec.try_into().map_err(|_| "Failed to generate 12-byte GCM nonce.".to_owned())?;
    let plaintext = aiden_json::to_string(cred);
    let sealed =
        seal_aes_gcm(&key, &nonce, plaintext.as_bytes(), b"").map_err(|e| format!("Encryption failed: {e}"))?;
    let mut packed = Vec::with_capacity(28 + sealed.ciphertext.len());
    packed.extend_from_slice(&nonce);
    packed.extend_from_slice(&sealed.tag);
    packed.extend_from_slice(&sealed.ciphertext);
    let cred_type = cred.get("type").and_then(Value::as_str).unwrap_or("oauth");
    let mut out = Object::new();
    out.insert("type", Value::from(cred_type));
    out.insert("ciphertext", Value::from(base64::engine::general_purpose::STANDARD.encode(packed)));
    Ok(Value::Object(out))
}

fn write_auth_json_atomic(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
    let body = format!("{}\n", aiden_json::to_string(value));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("Failed to create temporary auth file: {e}"))?;
    file.write_all(body.as_bytes()).map_err(|e| {
        fs::remove_file(&tmp).ok();
        format!("Failed to write temporary auth file: {e}")
    })?;
    file.sync_all().ok();
    drop(file);
    fs::rename(&tmp, path).map_err(|e| {
        fs::remove_file(&tmp).ok();
        format!("Failed to atomically replace {}: {e}", path.display())
    })
}

fn lookup_auth_entry_key<'a>(map: &'a Object, provider_id: &'a str) -> Option<&'a str> {
    if map.contains_key(provider_id) {
        return Some(provider_id);
    }
    if provider_id == "azure" && map.contains_key("azure-openai-responses") {
        return Some("azure-openai-responses");
    }
    None
}

fn read_auth_credential(agent_dir: &Path, provider_id: &str) -> Result<Option<(bool, String, Value)>, String> {
    let auth_path = agent_dir.join("auth.json");
    let Some(Value::Object(root)) = read_json_optional(&auth_path)? else {
        return Ok(None);
    };
    let is_v1 = root.get("version").and_then(Value::as_f64) == Some(1.0)
        && root.get("entries").and_then(Value::as_object).is_some();
    if is_v1 {
        let Some(entries) = root.get("entries").and_then(Value::as_object) else {
            return Ok(None);
        };
        let Some(key_name) = lookup_auth_entry_key(entries, provider_id) else {
            return Ok(None);
        };
        let entry = entries.get(key_name).ok_or_else(|| "Provider credential missing.".to_owned())?;
        let decrypted = decrypt_cli_credential_entry(agent_dir, entry)?;
        return Ok(Some((true, key_name.to_owned(), decrypted)));
    }
    let Some(key_name) = lookup_auth_entry_key(&root, provider_id) else {
        return Ok(None);
    };
    let entry = root.get(key_name).cloned().ok_or_else(|| "Provider credential missing.".to_owned())?;
    Ok(Some((false, key_name.to_owned(), entry)))
}

fn refresh_oauth_credential_http(
    provider_id: &str,
    cred: &Value,
    env: &EnvSnapshot,
    now_ms: f64,
) -> Result<Value, String> {
    let obj = cred.as_object().ok_or_else(|| "Stored OAuth credential is invalid.".to_owned())?;
    let refresh_token = obj
        .get("refresh")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("OAuth credential for {provider_id} has no refresh token."))?;

    if provider_id == "anthropic" {
        let token_url = obj
            .get("tokenUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| env.non_empty("AIDEN_ANTHROPIC_OAUTH_TOKEN_URL"))
            .unwrap_or(aiden_pi_ai::auth::ANTHROPIC_TOKEN_URL);
        let refreshed = aiden_pi_ai::auth::refresh_anthropic_token_at(token_url, &SystemClock::new(), refresh_token)?;
        let new_access = refreshed
            .access
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Anthropic OAuth refresh returned an empty access token.".to_owned())?;
        let new_refresh = refreshed.refresh.as_str().filter(|s| !s.is_empty()).unwrap_or(refresh_token);
        let mut updated = obj.clone();
        updated.insert("type", Value::from("oauth"));
        updated.insert("access", Value::from(new_access));
        updated.insert("refresh", Value::from(new_refresh));
        updated.insert("expires", Value::from(refreshed.expires));
        return Ok(Value::Object(updated));
    }

    let default_cfg = OpenAiChatGptOAuthConfig::default();
    let token_url = obj
        .get("tokenUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env.non_empty("AIDEN_OPENAI_OAUTH_TOKEN_URL"))
        .unwrap_or(&default_cfg.token_url);
    let client_id = obj
        .get("clientId")
        .or_else(|| obj.get("client_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(OPENAI_CHATGPT_DYNAMIC_CLIENT_ID);
    let resource =
        obj.get("resource").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or(&default_cfg.resource);

    let form_body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", refresh_token)
        .append_pair("client_id", client_id)
        .append_pair("resource", resource)
        .finish();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let response = agent
        .post(token_url)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .send(form_body.as_bytes())
        .map_err(|e| format!("OAuth token refresh request failed for {provider_id}: {e}"))?;
    let status = response.status().as_u16();
    let mut body = response.into_body();
    let text =
        body.read_to_string().map_err(|e| format!("OAuth token refresh response unreadable for {provider_id}: {e}"))?;
    if !(200..300).contains(&status) {
        return Err(format!("OAuth token refresh failed for {provider_id} (HTTP {status}): {text}"));
    }
    let parsed = aiden_json::parse(&text)
        .map_err(|e| format!("OAuth token refresh response invalid JSON for {provider_id}: {e}"))?;
    let resp_obj = parsed
        .as_object()
        .ok_or_else(|| format!("OAuth token refresh response for {provider_id} must be a JSON object."))?;
    let new_access = resp_obj
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("OAuth token refresh response for {provider_id} missing access_token."))?;
    let new_refresh = resp_obj
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(refresh_token);
    let expires_in =
        resp_obj.get("expires_in").and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(3600.0);
    let margin_ms = (OPENAI_CHATGPT_EXPIRY_MARGIN_MS as f64).min(expires_in * 1000.0 * 0.1);
    let new_expires = now_ms + expires_in * 1000.0 - margin_ms;

    let mut updated = obj.clone();
    updated.insert("type", Value::from("oauth"));
    updated.insert("access", Value::from(new_access));
    updated.insert("refresh", Value::from(new_refresh));
    updated.insert("expires", Value::from(new_expires));
    Ok(Value::Object(updated))
}

fn acquire_auth_writer_lease_blocking(agent_dir: &Path) -> Result<FileLease, String> {
    let writer_target = agent_dir.join("auth.json.writer");
    let clock = SystemClock::new();
    let deadline_ms = clock.now_ms().saturating_add(10_000);
    loop {
        match acquire_lease(&writer_target) {
            Ok(lease) => return Ok(lease),
            Err(err) => {
                if clock.now_ms() >= deadline_ms {
                    return Err(format!("Timed out waiting for auth.json writer lock: {err}"));
                }
                std::thread::park_timeout(Duration::from_millis(25));
            }
        }
    }
}

fn read_or_refresh_saved_provider_secret(
    agent_dir: &Path,
    provider_id: &str,
    env: &EnvSnapshot,
) -> Result<Option<String>, String> {
    let Some((_, _, cred)) = read_auth_credential(agent_dir, provider_id)? else {
        return Ok(None);
    };
    let now_ms = SystemClock::new().now_ms() as f64;
    if !oauth_needs_refresh(&cred, now_ms) {
        return Ok(extract_credential_secret(&cred));
    }

    // Expired or near-expiry OAuth credential: acquire exclusive cross-process file lock on
    // `auth.json.lock` plus the `auth.json.writer` lease, re-read to avoid duplicate refresh,
    // refresh via the OAuth token endpoint, and atomically write back `auth.json`.
    fs::create_dir_all(agent_dir).map_err(|e| e.to_string())?;
    let lock_path = agent_dir.join("auth.json.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
        .map_err(|e| format!("Failed to open {}: {e}", lock_path.display()))?;
    flock(&lock_file, FlockOperation::LockExclusive)
        .map_err(|e| format!("Failed to lock {}: {e}", lock_path.display()))?;
    let writer_lease = acquire_auth_writer_lease_blocking(agent_dir)?;

    let result = (|| -> Result<Option<String>, String> {
        let Some((is_v1, key_name, latest_cred)) = read_auth_credential(agent_dir, provider_id)? else {
            return Ok(None);
        };
        let now_locked_ms = SystemClock::new().now_ms() as f64;
        if !oauth_needs_refresh(&latest_cred, now_locked_ms) {
            return Ok(extract_credential_secret(&latest_cred));
        }
        let refreshed = refresh_oauth_credential_http(provider_id, &latest_cred, env, now_locked_ms)?;
        let auth_path = agent_dir.join("auth.json");
        let Some(Value::Object(mut root)) = read_json_optional(&auth_path)? else {
            return Err("auth.json disappeared during OAuth token refresh.".to_owned());
        };
        if is_v1 {
            let encrypted = encrypt_cli_credential_entry(agent_dir, &refreshed)?;
            let Some(Value::Object(mut entries)) = root.remove("entries") else {
                return Err("auth.json v1 store is missing entries during OAuth refresh.".to_owned());
            };
            entries.insert(key_name, encrypted);
            root.insert("entries", Value::Object(entries));
        } else {
            root.insert(key_name, refreshed.clone());
        }
        write_auth_json_atomic(&auth_path, &Value::Object(root))?;
        Ok(extract_credential_secret(&refreshed))
    })();

    drop(writer_lease);
    let _ignored = flock(&lock_file, FlockOperation::Unlock);
    result
}

/// Production credential resolver following TS precedence order:
/// 1. Saved credentials in `<agentDir>/auth.json` (encrypted v1 via `credentials/wrapping-key`
///    or legacy plaintext, with automatic locked OAuth refresh & atomic write-back on expiry),
/// 2. `models.json` `apiKey`,
/// 3. Provider environment variables from the captured [`EnvSnapshot`].
#[derive(Clone)]
pub struct CliProviderAuth {
    agent_dir: PathBuf,
    env: EnvSnapshot,
}

impl CliProviderAuth {
    /// Creates a credential resolver for `agent_dir` and a captured [`EnvSnapshot`].
    pub fn new(agent_dir: impl Into<PathBuf>, env: EnvSnapshot) -> Self {
        Self { agent_dir: agent_dir.into(), env }
    }
}

impl ProviderAuthPort for CliProviderAuth {
    fn resolve_api_key(&self, provider_id: &str, configured_key: Option<&str>) -> Result<Option<String>, String> {
        if let Some(saved) = read_or_refresh_saved_provider_secret(&self.agent_dir, provider_id, &self.env)? {
            return Ok(Some(saved));
        }
        if let Some(configured) = configured_key.map(str::trim).filter(|k| !k.is_empty()) {
            return Ok(Some(configured.to_owned()));
        }
        Ok(env_api_key(provider_id, &|name| self.env.get(name).map(str::to_owned)))
    }

    fn has_credentials(&self, provider_id: &str, configured_key: Option<&str>) -> bool {
        if read_auth_credential(&self.agent_dir, provider_id)
            .ok()
            .flatten()
            .and_then(|(_, _, cred)| extract_credential_secret(&cred))
            .is_some()
        {
            return true;
        }
        if configured_key.map(str::trim).is_some_and(|k| !k.is_empty()) {
            return true;
        }
        env_api_key(provider_id, &|name| self.env.get(name).map(str::to_owned)).is_some()
    }
}

/// Resolved provider/model credentials and stream dispatcher returned by [`CliModelRuntime::resolve_runtime_from_context`].
#[derive(Clone)]
pub struct ResolvedCliRuntime {
    /// Resolved model.
    pub model: Model,
    /// Configured `models.json` API key (if any); runtime auth resolution still consults `auth.json`
    /// and provider environment variables via [`ProviderAuthPort`].
    pub api_key: Option<String>,
    /// Authority check propagated from the underlying [`CliModelRuntime`].
    pub authority: Option<CliAuthorityCheck>,
    /// Underlying HTTP client.
    pub client: Client,
    auth: Arc<dyn ProviderAuthPort>,
}

/// Header transformation hook for [`ResolvedCliRuntime::stream_simple`].
pub type HeaderTransformFn = dyn Fn(Vec<(String, String)>) -> Result<Vec<(String, String)>, String> + Send + Sync;

impl ResolvedCliRuntime {
    /// Resolves the live API key or refreshed OAuth bearer token for this model's provider.
    pub fn resolved_api_key(&self) -> Result<Option<String>, String> {
        self.auth.resolve_api_key(&self.model.provider, self.api_key.as_deref())
    }

    /// Dispatches one streaming request through `aiden-pi-ai` with authority revalidation at
    /// pre-dispatch, `get_auth`, `transform_headers`, and `on_payload` boundaries.
    pub fn stream_simple(
        &self,
        context: &Context,
        options: &SimpleStreamOptions,
        abort: AbortHandle,
        transform_headers: Option<&HeaderTransformFn>,
        on_payload: Option<&PayloadFn>,
    ) -> Result<AssistantMessage, String> {
        let mut opts = options.clone();
        // 1. Pre-dispatch authority check
        if let Some(check) = &self.authority {
            check()?;
        }
        // 2. Credential resolution + authority revalidation
        let resolved_key = self.auth.resolve_api_key(&self.model.provider, self.api_key.as_deref())?;
        if opts.api_key.is_none() || opts.api_key == self.api_key {
            opts.api_key = resolved_key;
        }
        if let Some(check) = &self.authority {
            check()?;
        }
        // 3. Build request + run onPayload + authority check right after onPayload
        let now = SystemClock::new().now_ms() as f64;
        let gemini_xhigh = self.model.api == API_GOOGLE_GENERATIVE_AI
            && opts.reasoning.as_deref() == Some("xhigh")
            && self
                .model
                .thinking_map("xhigh")
                .and_then(Value::as_str)
                .is_some_and(|v| v.eq_ignore_ascii_case("xhigh"));
        if gemini_xhigh {
            opts.reasoning = Some("high".to_owned());
        }
        let (mut http_req, mut parser) = prepare_with_payload(&self.model, context, &opts, now, on_payload)?;
        if gemini_xhigh
            && let Ok(mut parsed) = aiden_json::parse(&http_req.body)
            && let Some(tc) = parsed
                .as_object_mut()
                .and_then(|root| root.get_mut("generationConfig"))
                .and_then(Value::as_object_mut)
                .and_then(|gc| gc.get_mut("thinkingConfig"))
                .and_then(Value::as_object_mut)
        {
            tc.insert("thinkingLevel", Value::from("XHIGH"));
            http_req.body = aiden_json::to_string(&parsed);
        }
        if let Some(check) = &self.authority {
            check()?;
        }
        // 4. transformHeaders + authority check right after transformHeaders
        if let Some(transform) = transform_headers {
            http_req.headers = transform(http_req.headers)?;
            if let Some(check) = &self.authority {
                check()?;
            }
        }
        // 5. Network dispatch
        let mut final_msg: Option<AssistantMessage> = None;
        aiden_pi_ai::transport::run(&http_req, parser.as_mut(), &abort, &mut |ev| match ev {
            AssistantMessageEvent::Done { message, .. } | AssistantMessageEvent::Error { error: message, .. } => {
                final_msg = Some(message);
            }
            _ => {}
        });
        final_msg.ok_or_else(|| "Model stream ended without a terminal message.".to_owned())
    }
}

/// CLI model runtime (`createCliModelRuntime`): built-in pinned Pi catalog + `<agentDir>/models.json`
/// + `<agentDir>/auth.json` / environment credential resolution.
#[derive(Clone)]
pub struct CliModelRuntime {
    inner: Arc<Mutex<CliModelRuntimeInner>>,
    client: Client,
}

struct CliModelRuntimeInner {
    providers: Vec<CliRegisteredProvider>,
    authority: Option<CliAuthorityCheck>,
    auth: Arc<dyn ProviderAuthPort>,
}

fn builtin_cli_providers() -> Vec<CliRegisteredProvider> {
    BUILTIN_PROVIDERS
        .iter()
        .map(|builtin| {
            let mut models = pinned_models(builtin.id);
            for model in &mut models {
                without_message_threads(model);
            }
            let default_api = models.first().map(|m| m.api.clone()).unwrap_or_else(|| match builtin.id {
                "anthropic" => API_ANTHROPIC_MESSAGES.to_owned(),
                "google" => API_GOOGLE_GENERATIVE_AI.to_owned(),
                _ => API_OPENAI_COMPLETIONS.to_owned(),
            });
            let base_url = if !builtin.base_url.is_empty() {
                builtin.base_url.to_owned()
            } else {
                models.first().map(|m| m.base_url.clone()).unwrap_or_default()
            };
            CliRegisteredProvider {
                id: builtin.id.to_owned(),
                name: builtin.name.to_owned(),
                api: default_api,
                base_url,
                api_key: None,
                can_refresh_models: true,
                models,
            }
        })
        .collect()
}

impl CliModelRuntime {
    /// Empty runtime.
    pub fn empty() -> Self {
        Self {
            inner: Arc::new(Mutex::new(CliModelRuntimeInner {
                providers: Vec::new(),
                authority: None,
                auth: Arc::new(StaticProviderAuth),
            })),
            client: Client::new(Arc::new(SystemClock::new())),
        }
    }

    /// Creates a CLI model runtime for `agent_dir` without touching the network, resolving
    /// credentials from `<agentDir>/auth.json`, `<agentDir>/models.json`, and the current
    /// environment snapshot.
    pub fn open(agent_dir: &Path) -> Result<Self, String> {
        Self::open_with_env(agent_dir, EnvSnapshot::capture_all())
    }

    /// Creates a CLI model runtime for `agent_dir` using an explicit [`EnvSnapshot`] for
    /// provider environment-variable fallback.
    pub fn open_with_env(agent_dir: &Path, env: EnvSnapshot) -> Result<Self, String> {
        Self::open_with_auth(agent_dir, Arc::new(CliProviderAuth::new(agent_dir, env)))
    }

    /// Creates a CLI model runtime for `agent_dir` with an injected [`ProviderAuthPort`].
    pub fn open_with_auth(agent_dir: &Path, auth: Arc<dyn ProviderAuthPort>) -> Result<Self, String> {
        let mut providers = builtin_cli_providers();

        if let Some(Value::Object(root)) = read_json_optional(&agent_dir.join("models.json"))?
            && let Some(Value::Object(map)) = root.get("providers")
        {
            for (pid, pval) in map {
                let Some(pobj) = pval.as_object() else { continue };
                let existing_idx = providers.iter().position(|p| p.id == *pid);
                let explicit_api = pobj.get("api").and_then(Value::as_str).filter(|s| !s.is_empty());
                let default_api = explicit_api
                    .map(str::to_owned)
                    .or_else(|| existing_idx.map(|i| providers[i].api.clone()))
                    .unwrap_or_else(|| API_OPENAI_COMPLETIONS.to_owned());
                let explicit_base_url = pobj.get("baseUrl").and_then(Value::as_str).filter(|s| !s.is_empty());
                let base_url = explicit_base_url
                    .map(str::to_owned)
                    .or_else(|| existing_idx.map(|i| providers[i].base_url.clone()))
                    .unwrap_or_default();
                let api_key = pobj.get("apiKey").and_then(Value::as_str).map(str::to_owned);
                let mut parsed_models = Vec::new();
                if let Some(arr) = pobj.get("models").and_then(Value::as_array) {
                    for mval in arr {
                        let Some(mobj) = mval.as_object() else { continue };
                        let id = mobj.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                        if id.is_empty() {
                            continue;
                        }
                        let name = mobj.get("name").and_then(Value::as_str).unwrap_or(&id).to_owned();
                        let api = mobj.get("api").and_then(Value::as_str).unwrap_or(&default_api).to_owned();
                        let reasoning = mobj.get("reasoning").and_then(Value::as_bool).unwrap_or(false);
                        let input: Vec<String> = mobj
                            .get("input")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                            .unwrap_or_else(|| vec!["text".to_owned()]);
                        let context_window = mobj.get("contextWindow").and_then(Value::as_f64).unwrap_or(32_000.0);
                        let max_tokens = mobj.get("maxTokens").and_then(Value::as_f64).unwrap_or(4096.0);
                        let cost = mobj
                            .get("cost")
                            .and_then(Value::as_object)
                            .map(|c| ModelCost {
                                input: c.get("input").and_then(Value::as_f64).unwrap_or(0.0),
                                output: c.get("output").and_then(Value::as_f64).unwrap_or(0.0),
                                cache_read: c.get("cacheRead").and_then(Value::as_f64).unwrap_or(0.0),
                                cache_write: c.get("cacheWrite").and_then(Value::as_f64).unwrap_or(0.0),
                                tiers: None,
                            })
                            .unwrap_or_default();
                        let prompt_cache =
                            mobj.get("promptCache").and_then(Value::as_object).map(|pc| PromptCacheConfig {
                                short: pc.get("short").and_then(Value::as_f64),
                                long: pc.get("long").and_then(Value::as_f64),
                            });
                        let thinking_level_map = mobj.get("thinkingLevelMap").and_then(Value::as_object).cloned();
                        let mut model = Model {
                            id,
                            name,
                            api,
                            provider: pid.clone(),
                            base_url: base_url.clone(),
                            reasoning,
                            input,
                            cost,
                            context_window,
                            max_tokens,
                            headers: None,
                            compat: None,
                            prompt_cache,
                            thinking_level_map,
                            ..Model::default()
                        };
                        without_message_threads(&mut model);
                        parsed_models.push(model);
                    }
                }
                if let Some(idx) = existing_idx {
                    let existing = &mut providers[idx];
                    if let Some(api) = explicit_api {
                        existing.api = api.to_owned();
                    }
                    if let Some(override_url) = explicit_base_url {
                        existing.base_url = override_url.to_owned();
                        for model in &mut existing.models {
                            model.base_url = override_url.to_owned();
                        }
                    }
                    if api_key.is_some() {
                        existing.api_key = api_key;
                    }
                    // Merge models.json overrides onto the built-in catalog without wiping built-in models.
                    for override_model in parsed_models {
                        if let Some(slot) = existing.models.iter_mut().find(|m| m.id == override_model.id) {
                            *slot = override_model;
                        } else {
                            existing.models.push(override_model);
                        }
                    }
                } else {
                    providers.push(CliRegisteredProvider {
                        id: pid.clone(),
                        name: pid.clone(),
                        api: default_api,
                        base_url,
                        api_key,
                        can_refresh_models: false,
                        models: parsed_models,
                    });
                }
            }
        }

        Ok(Self {
            inner: Arc::new(Mutex::new(CliModelRuntimeInner { providers, authority: None, auth })),
            client: Client::new(Arc::new(SystemClock::new())),
        })
    }

    /// Returns every registered provider.
    pub fn get_providers(&self) -> Vec<CliRegisteredProvider> {
        lock(&self.inner).providers.clone()
    }

    /// Looks up one registered provider by id.
    pub fn get_provider(&self, id: &str) -> Option<CliRegisteredProvider> {
        lock(&self.inner).providers.iter().find(|p| p.id == id).cloned()
    }

    /// Looks up one model by `(provider_id, model_id)`.
    pub fn get_model(&self, provider_id: &str, model_id: &str) -> Option<(Model, Option<String>)> {
        let guard = lock(&self.inner);
        let provider = guard.providers.iter().find(|p| p.id == provider_id)?;
        let model = provider.models.iter().find(|m| m.id == model_id)?;
        Some((model.clone(), provider.api_key.clone()))
    }

    /// Resolves the effective API key/token for `provider_id` through this runtime's
    /// [`ProviderAuthPort`] (`auth.json` -> `models.json` `apiKey` -> provider env var).
    pub fn resolve_api_key(&self, provider_id: &str) -> Result<Option<String>, String> {
        let (configured_key, auth) = {
            let guard = lock(&self.inner);
            let configured = guard.providers.iter().find(|p| p.id == provider_id).and_then(|p| p.api_key.clone());
            (configured, Arc::clone(&guard.auth))
        };
        auth.resolve_api_key(provider_id, configured_key.as_deref())
    }

    /// Returns available providers projected into `aiden-provider-prefs` [`Provider`] records
    /// (`listCliProviders` in `packages/cli/src/providers.ts`).
    pub fn list_available_providers(&self) -> Vec<Provider> {
        let (providers, auth) = {
            let guard = lock(&self.inner);
            (guard.providers.clone(), Arc::clone(&guard.auth))
        };
        let mut out = Vec::new();
        for provider in providers {
            if provider.models.is_empty() {
                continue;
            }
            let has_key = auth.has_credentials(&provider.id, provider.api_key.as_deref());
            let needs_key = provider.can_refresh_models;
            if needs_key && !has_key {
                continue;
            }
            let model_ids: Vec<String> = provider.models.iter().map(|m| m.id.clone()).collect();
            let mut metadata = BTreeMap::new();
            for model in &provider.models {
                let meta = pi_model_metadata_for(&provider.id, model);
                metadata.insert(
                    model.id.clone(),
                    ProviderModelMetadata {
                        source: meta.source.to_owned(),
                        name: Some(meta.name),
                        model_type: Some(meta.model_type.to_owned()),
                        vision: Some(meta.vision),
                        reasoning: Some(meta.reasoning),
                        thinking_levels: meta
                            .thinking_levels
                            .map(|levels| levels.into_iter().map(str::to_owned).collect()),
                        thinking_can_disable: meta.thinking_can_disable,
                        context_length: Some(meta.context_length),
                        ..ProviderModelMetadata::default()
                    },
                );
            }
            let kind = if provider.api == API_ANTHROPIC_MESSAGES { "anthropic" } else { "openai" };
            let default_model = pi_default_model_for(&provider.id, &model_ids);
            out.push(Provider {
                id: provider.id,
                kind: kind.to_owned(),
                label: provider.name,
                base_url: provider.base_url,
                models: model_ids,
                model_metadata: Some(metadata),
                default_model,
                needs_key,
                has_key,
                is_builtin: Some(provider.can_refresh_models),
                ..Provider::default()
            });
        }
        out
    }

    /// Projects this runtime's available models into the Aiden Remote `{ providers, defaults }`
    /// wire format matching `aiden-remote-server`'s `catalog::models(&providers)`.
    pub fn project_remote_models(&self, settings: &Value) -> Result<Value, String> {
        let providers = self.list_available_providers();
        let settings_owned = settings.clone();
        let remote = RemoteModels::new(Arc::new(move || providers.clone()), Arc::new(move || settings_owned.clone()));
        remote.list().map_err(|e| e.to_string())
    }

    /// Explicitly refreshes a refreshable provider's remote model catalog (never called automatically).
    pub fn refresh_provider_models(&self, provider_id: &str) -> Result<Vec<String>, String> {
        let provider =
            self.get_provider(provider_id).ok_or_else(|| format!("Provider {provider_id} is unavailable."))?;
        if !provider.can_refresh_models {
            return Err(format!("Provider {provider_id} does not support remote catalog refresh."));
        }
        let url = format!("{}/models", provider.base_url.trim_end_matches('/'));
        let body = guarded_http_get(&url)?;
        let parsed = aiden_json::parse(&body).map_err(|e| format!("Invalid model catalog response: {e}"))?;
        let ids: Vec<String> = parsed
            .get("data")
            .or_else(|| parsed.get("models"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| item.get("id").or_else(|| item.get("name")).and_then(Value::as_str).map(str::to_owned))
            .collect();
        Ok(ids)
    }

    /// Binds an authority revalidation check onto this runtime (`bindCliModelRuntimeAuthority`).
    pub fn bind_authority(&self, check: CliAuthorityCheck) {
        let mut guard = lock(&self.inner);
        guard.authority = Some(match guard.authority.take() {
            None => check,
            Some(prev) => Arc::new(move || {
                prev()?;
                check()
            }),
        });
    }

    /// Replaces the credential resolution port on this runtime.
    pub fn set_auth_port(&self, auth: Arc<dyn ProviderAuthPort>) {
        lock(&self.inner).auth = auth;
    }

    /// Resolves `(provider_id, model_id)` preserving bound runtime authority (`resolveRuntimeFromContext`).
    pub fn resolve_runtime_from_context(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Result<ResolvedCliRuntime, String> {
        let (model, api_key, authority, auth) = {
            let guard = lock(&self.inner);
            let provider = guard
                .providers
                .iter()
                .find(|p| p.id == provider_id)
                .ok_or_else(|| format!("Provider {provider_id} is unavailable."))?;
            let model = provider
                .models
                .iter()
                .find(|m| m.id == model_id)
                .ok_or_else(|| format!("Model {provider_id}/{model_id} is unavailable."))?
                .clone();
            (model, provider.api_key.clone(), guard.authority.clone(), Arc::clone(&guard.auth))
        };
        if let Some(check) = &authority {
            check()?;
        }
        Ok(ResolvedCliRuntime { model, api_key, authority, client: self.client.clone(), auth })
    }

    /// Returns current bound authority check.
    pub fn authority(&self) -> Option<CliAuthorityCheck> {
        lock(&self.inner).authority.clone()
    }

    /// Resolves `(provider_id, model_id)` from the runtime, falling back to constructing a custom
    /// [`Model`] only when `provider_id` itself is explicitly configured (e.g. a custom provider in
    /// `models.json` whose `models[]` list omits `model_id`). Never falls back to another provider.
    pub fn resolve_runtime_for_provider_or_custom(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Result<ResolvedCliRuntime, String> {
        if let Ok(resolved) = self.resolve_runtime_from_context(provider_id, model_id) {
            return Ok(resolved);
        }
        let (model, api_key, authority, auth) = {
            let guard = lock(&self.inner);
            let provider = guard
                .providers
                .iter()
                .find(|p| p.id == provider_id)
                .ok_or_else(|| format!("Provider {provider_id} is unavailable."))?;
            if provider.base_url.trim().is_empty() {
                return Err(format!("Model {provider_id}/{model_id} is unavailable."));
            }
            let mut model = Model {
                id: model_id.to_owned(),
                name: model_id.to_owned(),
                api: provider.api.clone(),
                provider: provider.id.clone(),
                base_url: provider.base_url.clone(),
                input: vec!["text".to_owned()],
                context_window: 32_000.0,
                max_tokens: 4_096.0,
                ..Model::default()
            };
            without_message_threads(&mut model);
            (model, provider.api_key.clone(), guard.authority.clone(), Arc::clone(&guard.auth))
        };
        if let Some(check) = &authority {
            check()?;
        }
        Ok(ResolvedCliRuntime { model, api_key, authority, client: self.client.clone(), auth })
    }
}

/// Real `aiden-agent-core` [`StreamFn`] adapter backed by [`ResolvedCliRuntime`] and
/// `aiden_pi_ai::transport`, streaming incremental [`AssistantMessageEvent`] frames (OpenAI
/// Completions, OpenAI Responses, Anthropic Messages, Google, and OAuth/Codex).
pub struct CliModelStreamFn {
    runtime: ResolvedCliRuntime,
}

impl CliModelStreamFn {
    /// Creates a streaming [`StreamFn`] over `runtime`.
    pub fn new(runtime: ResolvedCliRuntime) -> Self {
        Self { runtime }
    }
}

impl StreamFn for CliModelStreamFn {
    fn stream<'a, 'b>(
        &'a self,
        request: StreamRequest,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantEventStream, AgentError>> + Send + 'b>>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async move {
            let mut system_parts: Vec<String> = Vec::new();
            let mut tools: Vec<Tool> = Vec::new();
            let mut messages: Vec<Message> = Vec::new();
            for msg in request.messages {
                match msg {
                    Message::System(sys) => {
                        match &sys.content {
                            MessageContent::Text(t) if !t.is_empty() => system_parts.push(t.clone()),
                            MessageContent::Blocks(parts) => {
                                let joined: String = parts
                                    .iter()
                                    .filter_map(|p| match p {
                                        Content::Text(tb) => Some(tb.text.as_str()),
                                        _ => None,
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                if !joined.is_empty() {
                                    system_parts.push(joined);
                                }
                            }
                            _ => {}
                        }
                        if let Some(added) = sys.tools_added {
                            tools.extend(added);
                        }
                    }
                    other => messages.push(other),
                }
            }
            let context = Context {
                system_prompt: (!system_parts.is_empty()).then(|| system_parts.join("\n\n")),
                messages,
                tools: (!tools.is_empty()).then_some(tools),
            };
            let mut opts = SimpleStreamOptions {
                api_key: request.api_key.or_else(|| self.runtime.api_key.clone()),
                reasoning: request.reasoning,
                session_id: request.session_id,
                cache_retention: request.cache_retention,
                tool_choice: request.tool_choice,
                ..SimpleStreamOptions::default()
            };
            if let Some(check) = &self.runtime.authority {
                check().map_err(AgentError::new)?;
            }
            let resolved_key = self
                .runtime
                .auth
                .resolve_api_key(&self.runtime.model.provider, self.runtime.api_key.as_deref())
                .map_err(AgentError::new)?;
            if opts.api_key.is_none() || opts.api_key == self.runtime.api_key {
                opts.api_key = resolved_key;
            }
            if let Some(check) = &self.runtime.authority {
                check().map_err(AgentError::new)?;
            }
            let mut model = self.runtime.model.clone();
            if request.disable_continuation {
                without_message_threads(&mut model);
            }
            let now = SystemClock::new().now_ms() as f64;
            let (http_req, mut parser) =
                prepare_with_payload(&model, &context, &opts, now, None).map_err(AgentError::new)?;
            if let Some(check) = &self.runtime.authority {
                check().map_err(AgentError::new)?;
            }
            let abort = AbortHandle::new();
            let abort_bg = abort.clone();
            let cancel_sig = request.signal.clone();
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<AssistantMessageEvent>();
            let cancel_task = tokio::spawn(async move {
                cancel_sig.cancelled().await;
                abort_bg.abort();
            });
            tokio::task::spawn_blocking(move || {
                aiden_pi_ai::transport::run(&http_req, parser.as_mut(), &abort, &mut |ev| {
                    drop(tx.send(ev));
                });
                cancel_task.abort();
            });
            let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|ev| (ev, rx)) });
            Ok(Box::pin(stream) as AssistantEventStream)
        })
    }
}

/// Builds a live [`RemoteModels`] (`impl ModelsPort`) backed by [`CliModelRuntime`] and
/// `<agentDir>/settings.json`, returning `{ providers, defaults }` matching
/// `aiden-remote-server`'s `catalog::models(&providers)`.
///
/// Re-reads `auth.json`, `models.json`, and `settings.json` on each request so credential and
/// model changes take effect immediately without restarting `aiden serve`.
pub fn cli_remote_models(agent_dir: PathBuf, env: EnvSnapshot) -> RemoteModels {
    let dir_for_providers = agent_dir.clone();
    let dir_for_settings = agent_dir;
    RemoteModels::new(
        Arc::new(move || {
            CliModelRuntime::open_with_env(&dir_for_providers, env.clone())
                .map(|rt| rt.list_available_providers())
                .unwrap_or_default()
        }),
        Arc::new(move || {
            read_json_optional(&dir_for_settings.join("settings.json"))
                .ok()
                .flatten()
                .unwrap_or_else(|| Value::Object(Object::new()))
        }),
    )
}

/// Runs one Advisor consultation (`tool-free advisor`) through a [`CliModelRuntime`] with full authority checks.
pub fn run_advisor_consultation(
    runtime: &CliModelRuntime,
    provider_id: &str,
    model_id: &str,
    conversation: &[Message],
    extra_on_payload: Option<&PayloadFn>,
    abort: AbortHandle,
) -> Result<String, String> {
    let resolved = runtime.resolve_runtime_from_context(provider_id, model_id)?;
    let mut messages = vec![Message::System(SystemMessage {
        content: MessageContent::Text(
            "You are a tool-free advisor giving one concise second opinion on the conversation.".to_owned(),
        ),
        sections: None,
        tools_added: None,
        tools_removed: None,
        timestamp: 0.0,
    })];
    for m in conversation {
        if !matches!(m, Message::System(_)) {
            messages.push(m.clone());
        }
    }
    let context = Context { system_prompt: None, messages, tools: None };
    let opts = SimpleStreamOptions { api_key: resolved.api_key.clone(), ..SimpleStreamOptions::default() };
    let msg = resolved.stream_simple(&context, &opts, abort, None, extra_on_payload)?;
    if msg.stop_reason == StopReason::Error || msg.stop_reason == StopReason::Aborted {
        return Err(msg.error_message.unwrap_or_else(|| "Advisor consultation failed.".to_owned()));
    }
    Ok(assistant_text(&msg))
}

fn assistant_text(msg: &AssistantMessage) -> String {
    msg.content
        .iter()
        .filter_map(|c| match c {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

// ===========================================================================
// 8. Chat activity registry & server visual collector
// ===========================================================================

/// Snapshot of active and attention-waiting chats (`ChatActivitySnapshot`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatActivitySnapshot {
    /// Chats currently running a generation.
    pub active_chat_ids: Vec<String>,
    /// Chats currently awaiting a tool approval.
    pub approval_chat_ids: Vec<String>,
}

/// Listener invoked when chat activity changes; may return `Err` to simulate listener failures.
pub type ActivityListener = Arc<dyn Fn(&ChatActivitySnapshot) -> Result<(), String> + Send + Sync>;

struct ActivityInner {
    stream_chat_ids: HashMap<String, String>,
    active_counts: HashMap<String, usize>,
    approvals: HashMap<String, String>, // prompt_id -> stream_id
    listeners: Vec<(u64, ActivityListener)>,
    next_listener_id: u64,
}

/// Tracks active streams and approval attention per chat (`ChatActivityRegistry`).
pub struct ChatActivityRegistry {
    inner: Mutex<ActivityInner>,
}

impl Default for ChatActivityRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatActivityRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(ActivityInner {
                stream_chat_ids: HashMap::new(),
                active_counts: HashMap::new(),
                approvals: HashMap::new(),
                listeners: Vec::new(),
                next_listener_id: 1,
            }),
        }
    }

    /// Registers a change listener and returns an unsubscribe closure.
    pub fn on_change(self: &Arc<Self>, listener: ActivityListener) -> Box<dyn FnOnce() + Send> {
        let id = {
            let mut g = lock(&self.inner);
            let id = g.next_listener_id;
            g.next_listener_id += 1;
            g.listeners.push((id, listener));
            id
        };
        let weak = Arc::downgrade(self);
        Box::new(move || {
            if let Some(reg) = weak.upgrade() {
                lock(&reg.inner).listeners.retain(|(k, _)| *k != id);
            }
        })
    }

    /// Current snapshot.
    pub fn snapshot(&self) -> ChatActivitySnapshot {
        let g = lock(&self.inner);
        Self::snapshot_from(&g)
    }

    fn snapshot_from(g: &ActivityInner) -> ChatActivitySnapshot {
        let mut active: Vec<String> = g.active_counts.keys().cloned().collect();
        active.sort();
        let mut approval_set = BTreeSet::new();
        for stream_id in g.approvals.values() {
            if let Some(chat_id) = g.stream_chat_ids.get(stream_id) {
                approval_set.insert(chat_id.clone());
            }
        }
        ChatActivitySnapshot { active_chat_ids: active, approval_chat_ids: approval_set.into_iter().collect() }
    }

    fn notify(&self) -> Result<(), String> {
        let (snap, listeners) = {
            let g = lock(&self.inner);
            let snap = Self::snapshot_from(&g);
            let ls: Vec<ActivityListener> = g.listeners.iter().map(|(_, l)| Arc::clone(l)).collect();
            (snap, ls)
        };
        for listener in listeners {
            listener(&snap)?;
        }
        Ok(())
    }

    /// Marks `stream_id` active on `chat_id`.
    pub fn begin(&self, stream_id: &str, chat_id: &str) -> Result<(), String> {
        let changed = {
            let mut g = lock(&self.inner);
            if g.stream_chat_ids.get(stream_id).map(String::as_str) == Some(chat_id) {
                false
            } else {
                g.stream_chat_ids.insert(stream_id.to_owned(), chat_id.to_owned());
                let count = g.active_counts.entry(chat_id.to_owned()).or_insert(0);
                let was_zero = *count == 0;
                *count += 1;
                was_zero
            }
        };
        if changed {
            self.notify()?;
        }
        Ok(())
    }

    /// Marks `stream_id` settled and drops any attention prompts belonging to it.
    pub fn settle(&self, stream_id: &str) -> Result<(), String> {
        let changed = {
            let mut g = lock(&self.inner);
            let Some(chat_id) = g.stream_chat_ids.remove(stream_id) else {
                return Ok(());
            };
            let before = g.approvals.len();
            g.approvals.retain(|_, s| s != stream_id);
            let att_changed = g.approvals.len() != before;
            if let Some(count) = g.active_counts.get_mut(&chat_id) {
                if *count > 1 {
                    *count -= 1;
                    att_changed
                } else {
                    g.active_counts.remove(&chat_id);
                    true
                }
            } else {
                att_changed
            }
        };
        if changed {
            self.notify()?;
        }
        Ok(())
    }

    /// Records a pending approval attention prompt.
    pub fn request_attention(&self, prompt_id: &str, stream_id: &str) -> Result<(), String> {
        {
            let mut g = lock(&self.inner);
            if !g.stream_chat_ids.contains_key(stream_id) {
                return Ok(());
            }
            g.approvals.insert(prompt_id.to_owned(), stream_id.to_owned());
        }
        self.notify()
    }

    /// Clears a pending approval attention prompt.
    pub fn resolve_attention(&self, prompt_id: &str) -> Result<(), String> {
        let removed = lock(&self.inner).approvals.remove(prompt_id).is_some();
        if removed {
            self.notify()?;
        }
        Ok(())
    }
}

/// Formats the approval summary shown on a paired phone (`daemonApprovalSummary`).
pub fn daemon_approval_summary(tool_name: &str, input: &Value) -> String {
    if let Some(obj) = input.as_object() {
        let only = |key: &str, alongside: &[&str]| -> Option<&str> {
            let all_ok = obj
                .keys()
                .all(|k| k == key || (alongside.contains(&k.as_str()) && obj.get(k).and_then(Value::as_str).is_some()));
            if !all_ok {
                return None;
            }
            obj.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty())
        };
        let readable = match tool_name {
            "run_command" => only("command", &["description"]).map(|c| format!("Run command: {c}")),
            "read_file" => only("path", &[]).map(|p| format!("Read file: {p}")),
            "list_dir" => only("path", &[]).map(|p| format!("List folder: {p}")),
            _ => None,
        };
        if let Some(text) = readable {
            return text;
        }
    }
    format!("{tool_name}: {}", aiden_json::to_string(input))
}

const HOOK_ASK_SUMMARY_CHARS: usize = 400;
const REMOTE_APPROVAL_INPUT_BUDGET_BYTES: usize = 1_700;

/// Tool result text for `render_ui` (`uiVisualResultText`).
pub fn ui_visual_result_text(title: &str, fallback_text: &str, shown: bool) -> String {
    let quoted = aiden_json::to_string(&Value::from(title));
    let head = if shown {
        format!(
            "Shown as text: phones and Macs paired to this server show {quoted} as the text below, not as a drawn visual (charts appear as rows of values), so nothing in it can be tapped or changed."
        )
    } else {
        format!(
            "Not shown: the person cannot see {quoted}, because this reply or chat already has as many visuals as it can hold. Give the key facts in your reply as text or a Markdown table. Its text would have been:"
        )
    };
    format!("{head}\n\n{fallback_text}")
}

/// Maps daemon tool names to the canonical names hooks match against (`daemonHookToolName`).
pub fn daemon_hook_tool_name(tool_name: &str) -> &str {
    match tool_name {
        "bash" => "run_command",
        "write" => "write_file",
        "edit" => "edit_file",
        "read" => "read_file",
        "grep" => "grep",
        "find" => "glob",
        "ls" => "list_dir",
        other => other,
    }
}

// ===========================================================================
// 9. Daemon compaction memory filter (daemon-compaction-memory.ts)
// ===========================================================================

/// Cached session prefix stored after a completed turn for cached-prefix compaction.
#[derive(Debug, Clone)]
pub struct CachedSessionPrefix {
    /// Model id + api used on the turn.
    pub provider: String,
    /// Model id.
    pub model_id: String,
    /// System prompt sent on the turn.
    pub system_prompt: String,
    /// Tools sent on the turn.
    pub tools: Vec<Tool>,
    /// Transcript messages up to and including the turn's reply.
    pub messages: Vec<Message>,
    /// Stable head if present.
    pub stable_head: Option<String>,
}

/// Inputs for [`compact_without_memory_facts`].
pub struct CompactionInput<'a> {
    /// Model runtime used to dispatch the summarization request.
    pub runtime: &'a CliModelRuntime,
    /// Model used for summarization.
    pub model: &'a Model,
    /// Optional explicit API key override (`None` resolves via `runtime`'s `ProviderAuthPort`).
    pub api_key: Option<&'a str>,
    /// Conversation messages to summarize.
    pub messages_to_summarize: &'a [Message],
    /// Memory facts previously injected into this chat's prompt.
    pub told_facts: &'a HashSet<String>,
    /// Currently approved memory facts for the workspace.
    pub approved_facts: &'a [String],
    /// Optional cached session prefix from the just-completed turn for cached-prefix continuation.
    pub cached_prefix: Option<&'a CachedSessionPrefix>,
    /// Current session branch entries (used to detect memory facts recorded in the branch).
    pub branch_entries: &'a [aiden_agent_runtime::SessionEntry],
    /// Optional authority revalidation hook checked before/during compaction dispatch.
    pub assert_authority: Option<&'a CliAuthorityCheck>,
    /// Abort handle tied to turn cancellation/shutdown.
    pub abort: AbortHandle,
}

/// Runs compaction for a daemon chat, stripping memory facts from the summarizer input and
/// discarding any summary that restates a told or removed fact (`compactWithoutMemoryFacts`).
pub fn compact_without_memory_facts(input: CompactionInput<'_>) -> Result<Option<String>, String> {
    let CompactionInput {
        runtime,
        model,
        api_key,
        messages_to_summarize,
        told_facts,
        approved_facts,
        cached_prefix,
        branch_entries,
        assert_authority,
        abort,
    } = input;
    if let Some(check) = assert_authority {
        check()?;
    }
    let mut facts = memory_fact_lines_in_branch(branch_entries);
    for f in told_facts {
        facts.push(f.clone());
    }
    for f in approved_facts {
        facts.push(f.clone());
    }
    let agent_msgs: Vec<AgentMessage> = messages_to_summarize.iter().map(message_to_agent).collect();
    let filtered_msgs: Vec<Message> =
        without_memory_facts(&agent_msgs).into_iter().filter_map(|m| m.to_llm()).collect();

    if let Some(check) = assert_authority {
        check()?;
    }

    let summary_text = if facts.is_empty()
        && let Some(prefix) = cached_prefix
        && prefix.provider == model.provider
        && prefix.model_id == model.id
    {
        // Cached-prefix continuation: identical system, tools, and messages + summary instruction,
        // at default cache lifetime (`CacheRetention::Short`, never `1h`).
        let mut msgs = vec![Message::System(SystemMessage {
            content: MessageContent::Text(prefix.system_prompt.clone()),
            sections: None,
            tools_added: if prefix.tools.is_empty() { None } else { Some(prefix.tools.clone()) },
            tools_removed: None,
            timestamp: 0.0,
        })];
        msgs.extend(prefix.messages.clone());
        msgs.push(Message::User(UserMessage {
            content: MessageContent::Text(aiden_compaction::cached_prefix::cached_prefix_summary_instruction(None)),
            timestamp: 0.0,
        }));
        let context = Context { system_prompt: None, messages: msgs, tools: None };
        let opts = SimpleStreamOptions {
            api_key: api_key.map(str::to_owned),
            cache_retention: Some(CacheRetention::Short),
            ..SimpleStreamOptions::default()
        };
        let resolved = runtime.resolve_runtime_from_context(&model.provider, &model.id)?;
        let stable_head = prefix.stable_head.clone();
        let on_payload: Option<Box<PayloadFn>> = stable_head.map(|head| {
            Box::new(move |payload: &Value, payload_model: &Model| {
                with_prompt_cache_breakpoints_payload(
                    payload,
                    &payload_model.api,
                    Some(head.as_str()),
                    aiden_generation_core::prompt_cache::CacheModel {
                        id: Some(&payload_model.id),
                        name: Some(&payload_model.name),
                    },
                )
            }) as Box<PayloadFn>
        });
        let resp = resolved.stream_simple(&context, &opts, abort, None, on_payload.as_deref())?;
        if resp.stop_reason == StopReason::Aborted {
            return Ok(None);
        }
        if resp.stop_reason == StopReason::Error {
            return Err(resp.error_message.unwrap_or_else(|| "Compaction failed.".to_owned()));
        }
        assistant_text(&resp)
    } else {
        if let Some(check) = assert_authority {
            check()?;
        }
        // Isolated compaction request: Pi's summarizer prompt + single user message containing filtered history.
        let mut transcript = String::new();
        for m in &filtered_msgs {
            match m {
                Message::User(u) => {
                    transcript.push_str("User: ");
                    transcript.push_str(&message_content_text(&u.content));
                    transcript.push('\n');
                }
                Message::Assistant(a) => {
                    transcript.push_str("Assistant: ");
                    transcript.push_str(&assistant_text(a));
                    transcript.push('\n');
                }
                _ => {}
            }
        }
        let msgs = vec![
            Message::System(SystemMessage {
                content: MessageContent::Text(
                    "You are a conversation summarizer. Produce a concise factual summary of the conversation."
                        .to_owned(),
                ),
                sections: None,
                tools_added: None,
                tools_removed: None,
                timestamp: 0.0,
            }),
            Message::User(UserMessage {
                content: MessageContent::Text(format!("Summarize this conversation:\n\n{transcript}")),
                timestamp: 0.0,
            }),
        ];
        let context = Context { system_prompt: None, messages: msgs, tools: None };
        let opts = SimpleStreamOptions {
            api_key: api_key.map(str::to_owned),
            cache_retention: Some(CacheRetention::Short),
            ..SimpleStreamOptions::default()
        };
        let resolved = runtime.resolve_runtime_from_context(&model.provider, &model.id)?;
        let resp = resolved.stream_simple(&context, &opts, abort, None, None)?;
        if resp.stop_reason == StopReason::Aborted {
            return Ok(None);
        }
        if resp.stop_reason == StopReason::Error {
            return Err(resp.error_message.unwrap_or_else(|| "Compaction failed.".to_owned()));
        }
        assistant_text(&resp)
    };

    let kept = without_stated_memory_facts(&summary_text, &facts);
    if kept.restated {
        return Ok(None);
    }
    Ok(Some(kept.text))
}

fn message_to_agent(msg: &Message) -> AgentMessage {
    match msg {
        Message::System(s) => AgentMessage::System(s.clone()),
        Message::User(u) => AgentMessage::User(u.clone()),
        Message::Assistant(a) => AgentMessage::Assistant(a.clone()),
        Message::ToolResult(t) => AgentMessage::ToolResult(t.clone().into()),
    }
}

fn to_serde_json(val: &Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(val)).unwrap_or(serde_json::Value::Null)
}

fn message_content_text(content: &MessageContent) -> String {
    content.text("")
}

// ===========================================================================
// 10. Bot runtime hooks & Owner interface for DaemonChats
// ===========================================================================

/// Async execution callback for [`DaemonCustomTool`].
pub type DaemonToolExecutor =
    Arc<dyn Fn(String, Value, CancellationToken) -> BoxFut<'static, Result<String, String>> + Send + Sync>;

/// A custom tool supplied by a Bot runtime (`fakeBots` in tests).
#[derive(Clone)]
pub struct DaemonCustomTool {
    /// Tool name.
    pub name: String,
    /// Tool description.
    pub description: String,
    /// JSON schema parameters.
    pub parameters: Value,
    /// Whether calls in a batch execute sequentially.
    pub sequential: bool,
    /// Async tool execution callback.
    pub execute: DaemonToolExecutor,
}

/// Bot generation runtime hook for daemon turns.
#[derive(Clone)]
pub struct DaemonBotRuntime {
    /// Workspace id of the Bot's managed home.
    pub managed_workspace_id: String,
    /// Bot instructions appended to system prompt.
    pub instructions: String,
    /// Custom Bot tools.
    pub tools: Vec<DaemonCustomTool>,
    /// Authority revalidation callback invoked before effects and provider calls.
    pub revalidate_before_effect: Arc<dyn Fn() -> BoxFut<'static, Result<(), String>> + Send + Sync>,
}

/// Event sink callback invoked synchronously whenever [`DaemonTurnOwnerClient::send`] delivers
/// an event to a live (non-destroyed) owner.
pub type OwnerEventSink = Arc<dyn Fn(&str, &Value) + Send + Sync>;

type InvalidatedListener = Box<dyn Fn() + Send + Sync>;

/// Client event sink (`ownerFor` in tests / Remote stream owner in production).
#[derive(Clone)]
pub struct DaemonTurnOwnerClient {
    /// Owner document id (e.g. `remote:<device>:<stream>` or `"owner"`).
    pub document_id: String,
    /// Owner kind (`"remote"`, `"telegram"`, `"bot"`, etc.).
    pub kind: String,
    destroyed: Arc<AtomicBool>,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    invalidated_listeners: Arc<Mutex<Vec<InvalidatedListener>>>,
    event_sinks: Arc<Mutex<Vec<OwnerEventSink>>>,
    event_notify: Arc<Notify>,
}

impl DaemonTurnOwnerClient {
    /// Creates a new remote owner client.
    pub fn new(document_id: impl Into<String>) -> Self {
        Self::with_kind(document_id, "remote")
    }

    /// Creates an owner client with an explicit `kind` (e.g. `"remote"`, `"telegram"`, `"bot"`).
    pub fn with_kind(document_id: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            document_id: document_id.into(),
            kind: kind.into(),
            destroyed: Arc::new(AtomicBool::new(false)),
            events: Arc::default(),
            invalidated_listeners: Arc::default(),
            event_sinks: Arc::default(),
            event_notify: Arc::new(Notify::new()),
        }
    }

    /// Attaches a live event sink (e.g. bridging `chat:delta` / `chat:done` / `chat:error` /
    /// `chat:approval` directly into `StreamService`).
    pub fn with_event_sink(self, sink: OwnerEventSink) -> Self {
        lock(&self.event_sinks).push(sink);
        self
    }

    /// Registers a live event sink callback on an existing owner client.
    pub fn on_event(&self, sink: OwnerEventSink) {
        lock(&self.event_sinks).push(sink);
    }

    /// Whether the owner has been invalidated.
    pub fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    /// Marks the owner destroyed and fires invalidation listeners.
    pub fn invalidate(&self) {
        if self.destroyed.swap(true, Ordering::SeqCst) {
            return;
        }
        let listeners: Vec<_> = std::mem::take(&mut *lock(&self.invalidated_listeners));
        for f in listeners {
            f();
        }
    }

    /// Registers an invalidation callback.
    pub fn on_invalidated(&self, cb: impl Fn() + Send + Sync + 'static) {
        if self.is_destroyed() {
            cb();
            return;
        }
        lock(&self.invalidated_listeners).push(Box::new(cb));
    }

    /// Delivers an event to the owner (silently ignored once destroyed).
    pub fn send(&self, channel: &str, payload: Value) {
        if self.is_destroyed() {
            return;
        }
        let sinks = lock(&self.event_sinks).clone();
        for sink in sinks {
            sink(channel, &payload);
        }
        lock(&self.events).push((channel.to_owned(), payload));
        self.event_notify.notify_waiters();
    }

    /// Snapshot of all delivered events.
    pub fn all_events(&self) -> Vec<(String, Value)> {
        lock(&self.events).clone()
    }

    /// Snapshot of all events delivered on `channel`.
    pub fn of(&self, channel: &str) -> Vec<Value> {
        lock(&self.events).iter().filter(|(c, _)| c == channel).map(|(_, v)| v.clone()).collect()
    }

    /// Waits for the first event on `channel` (returning immediately if already delivered).
    pub async fn next(&self, channel: &str) -> Value {
        loop {
            let notified = self.event_notify.notified();
            if let Some(val) = lock(&self.events).iter().find(|(c, _)| c == channel).map(|(_, v)| v.clone()) {
                return val;
            }
            notified.await;
        }
    }
}

/// Parameters for starting a daemon chat turn (`ChatStartParams`).
#[derive(Debug, Clone)]
pub struct DaemonTurnStartParams {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
    /// User message text.
    pub text: String,
    /// Usage source (`"chat"`, `"scheduled"`, `"telegram"`).
    pub usage_source: String,
    /// Optional Bot audience id.
    pub bot_audience_id: Option<String>,
}

// ===========================================================================
// 10b. Real workspace coding tools, generation watchdog, and usage ledger
// ===========================================================================

/// Default provider/tool inactivity timeout for [`GenerationWatchdog`] (5 minutes).
pub const GENERATION_WATCHDOG_INACTIVITY_MS: u64 = 5 * 60 * 1000;
/// Default total generation lifetime ceiling for [`GenerationWatchdog`] (6 hours).
pub const GENERATION_WATCHDOG_MAX_DURATION_MS: u64 = 6 * 60 * 60 * 1000;

/// Reason a [`GenerationWatchdog`] expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogExpiry {
    /// No provider or tool activity for the inactivity window.
    Inactive,
    /// Total generation duration exceeded the maximum deadline.
    Deadline,
}

/// Bounds provider/tool silence independently from total generation lifetime
/// (`packages/cli/src/generation-watchdog.ts`).
pub struct GenerationWatchdog {
    dispose_token: CancellationToken,
    activity_notify: Arc<Notify>,
}

impl GenerationWatchdog {
    /// Starts a watchdog using the default 5-minute inactivity and 6-hour lifetime limits.
    pub fn start_default(on_expire: impl FnOnce(WatchdogExpiry) + Send + 'static) -> Self {
        Self::start(
            Duration::from_millis(GENERATION_WATCHDOG_INACTIVITY_MS),
            Duration::from_millis(GENERATION_WATCHDOG_MAX_DURATION_MS),
            on_expire,
        )
    }

    /// Starts a watchdog with explicit `inactivity` and `max_duration` windows.
    pub fn start(
        inactivity: Duration,
        max_duration: Duration,
        on_expire: impl FnOnce(WatchdogExpiry) + Send + 'static,
    ) -> Self {
        let dispose_token = CancellationToken::new();
        let activity_notify = Arc::new(Notify::new());
        let dispose_bg = dispose_token.clone();
        let notify_bg = Arc::clone(&activity_notify);
        tokio::spawn(async move {
            let mut on_expire = Some(on_expire);
            let deadline_sleep = tokio::time::sleep(max_duration);
            tokio::pin!(deadline_sleep);
            let idle_sleep = tokio::time::sleep(inactivity);
            tokio::pin!(idle_sleep);
            loop {
                tokio::select! {
                    biased;
                    () = dispose_bg.cancelled() => return,
                    () = &mut deadline_sleep => {
                        if let Some(cb) = on_expire.take() {
                            cb(WatchdogExpiry::Deadline);
                        }
                        return;
                    }
                    () = &mut idle_sleep => {
                        if let Some(cb) = on_expire.take() {
                            cb(WatchdogExpiry::Inactive);
                        }
                        return;
                    }
                    () = notify_bg.notified() => {
                        idle_sleep.as_mut().reset(tokio::time::Instant::now() + inactivity);
                    }
                }
            }
        });
        Self { dispose_token, activity_notify }
    }

    /// Records provider/tool activity, resetting the inactivity timer.
    pub fn activity(&self) {
        if !self.dispose_token.is_cancelled() {
            self.activity_notify.notify_one();
        }
    }

    /// Records an agent event; only model deltas and tool execution events reset inactivity.
    pub fn record_event(&self, event_type: &str) {
        if matches!(
            event_type,
            "message_update" | "tool_execution_start" | "tool_execution_update" | "tool_execution_end"
        ) {
            self.activity();
        }
    }

    /// Cancels both timers without firing the expiry callback.
    pub fn dispose(&self) {
        self.dispose_token.cancel();
    }
}

impl Drop for GenerationWatchdog {
    fn drop(&mut self) {
        self.dispose();
    }
}

/// Incremental byte meter for streamed scheduled replies (counts each block once, including
/// tool call arguments, thinking text, and encrypted reasoning signatures).
#[derive(Debug, Default)]
pub struct ReplyMeter {
    committed: usize,
    message_blocks: BTreeMap<usize, usize>,
}

impl ReplyMeter {
    /// Creates an empty meter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Commits the current message's blocks before starting a new assistant message.
    pub fn next_message(&mut self) {
        self.committed = self.total();
        self.message_blocks.clear();
    }

    fn total(&self) -> usize {
        self.committed + self.message_blocks.values().sum::<usize>()
    }

    /// Accounts for one streamed Pi event and returns the cumulative byte count.
    pub fn add(&mut self, event: &serde_json::Value) -> usize {
        let kind = event.get("type").and_then(serde_json::Value::as_str).unwrap_or("");
        let idx = event.get("contentIndex").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        match kind {
            "text_delta" | "thinking_delta" => {
                let delta_len = event.get("delta").and_then(serde_json::Value::as_str).map_or(0, str::len);
                let entry = self.message_blocks.entry(idx).or_insert(0);
                *entry += delta_len;
            }
            "text_end" => {
                let len = event.get("content").and_then(serde_json::Value::as_str).map_or(0, str::len);
                let entry = self.message_blocks.entry(idx).or_insert(0);
                *entry = (*entry).max(len);
            }
            "toolcall_end" => {
                let args_len = event
                    .get("toolCall")
                    .and_then(|tc| tc.get("arguments"))
                    .map_or(0, |a| serde_json::to_string(a).map_or(0, |s| s.len()));
                let entry = self.message_blocks.entry(idx).or_insert(0);
                *entry = (*entry).max(args_len);
            }
            "thinking_end" => {
                let content_len = event.get("content").and_then(serde_json::Value::as_str).map_or(0, str::len);
                let sig_len = event
                    .get("partial")
                    .and_then(|p| p.get("content"))
                    .and_then(serde_json::Value::as_array)
                    .and_then(|arr| arr.get(idx))
                    .and_then(|block| block.get("thinkingSignature"))
                    .and_then(serde_json::Value::as_str)
                    .map_or(0, str::len);
                let entry = self.message_blocks.entry(idx).or_insert(0);
                *entry = (*entry).max(content_len + sig_len);
            }
            _ => {}
        }
        self.total()
    }

    /// Accounts for final terminal content blocks (e.g. post-stream `thinkingSignature`).
    pub fn finish(&mut self, message: &serde_json::Value) -> usize {
        if let Some(content) = message.get("content").and_then(serde_json::Value::as_array) {
            for (idx, block) in content.iter().enumerate() {
                let mut size = 0usize;
                if let Some(t) = block.get("text").and_then(serde_json::Value::as_str) {
                    size += t.len();
                }
                if let Some(t) = block.get("thinking").and_then(serde_json::Value::as_str) {
                    size += t.len();
                }
                if let Some(sig) = block.get("thinkingSignature").and_then(serde_json::Value::as_str) {
                    size += sig.len();
                }
                if let Some(args) = block.get("arguments") {
                    size += serde_json::to_string(args).map_or(0, |s| s.len());
                }
                let entry = self.message_blocks.entry(idx).or_insert(0);
                *entry = (*entry).max(size);
            }
        }
        self.total()
    }

    /// Accounts for a completed [`AssistantMessage`] and returns the cumulative byte count.
    pub fn finish_assistant(&mut self, msg: &AssistantMessage) -> usize {
        for (idx, block) in msg.content.iter().enumerate() {
            let size = match block {
                Content::Text(t) => t.text.len() + t.text_signature.as_ref().map_or(0, String::len),
                Content::Thinking(th) => th.thinking.len() + th.thinking_signature.as_ref().map_or(0, String::len),
                Content::ToolCall(tc) => aiden_json::to_string(&Value::Object(tc.arguments.clone())).len(),
                Content::Image(_) => 0,
            };
            let entry = self.message_blocks.entry(idx).or_insert(0);
            *entry = (*entry).max(size);
        }
        self.total()
    }
}

/// Builds a [`UsageRequestRecord`] from a completed, failed, or cancelled [`AssistantMessage`].
fn usage_record_for(source: &str, message: &AssistantMessage, now_ms: f64) -> UsageRequestRecord {
    let tokens = reported_tokens(Some(&message.usage));
    let has_cost = tokens.is_some() || message.usage.cost.total > 0.0;
    let status = match message.stop_reason {
        StopReason::Aborted => UsageRequestStatus::Cancelled,
        StopReason::Error | StopReason::Length => UsageRequestStatus::Failed,
        _ => UsageRequestStatus::Completed,
    };
    let timestamp = if message.timestamp > 0.0 { message.timestamp } else { now_ms };
    UsageRequestRecord {
        timestamp: Some(timestamp),
        source: source.to_owned(),
        provider_id: message.provider.clone(),
        provider_label: message.provider.clone(),
        model_id: message.model.clone(),
        model_label: message.model.clone(),
        local: matches!(message.provider.as_str(), "ollama" | "lmstudio"),
        status,
        tokens,
        cost_status: if has_cost { UsageCostStatus::Reported } else { UsageCostStatus::Unavailable },
        cost_usd: has_cost.then_some(message.usage.cost.total),
    }
}

fn open_usage_store(agent_dir: &Path) -> UsageStore {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let ids: Arc<dyn IdSource> = Arc::new(RandomIds);
    let seams = StoreSeams { clock: Arc::clone(&clock), ids, sync_directory: None };
    UsageStore::new(
        Arc::new(DataStoreUsagePersistence(usage_store_file(agent_dir, seams))),
        clock,
        Arc::new(UTC),
        UsageStoreOptions::default(),
    )
}

/// Records every produced assistant message's usage under the cross-process `usage-writer` lease
/// into `<agentDir>/usage.json` (`packages/cli/src/usage-ledger.ts` `recordUsages`).
pub fn record_usages(agent_dir: &Path, source: &str, messages: &[AssistantMessage]) -> Result<(), String> {
    if messages.is_empty() {
        return Ok(());
    }
    let now_ms = SystemClock::new().now_ms() as f64;
    let records: Vec<UsageRequestRecord> = messages.iter().map(|m| usage_record_for(source, m, now_ms)).collect();
    let lease = acquire_lease(&agent_dir.join("usage-writer"))?;
    let store = open_usage_store(agent_dir);
    let mut last_err: Option<String> = None;
    for rec in &records {
        if let Err(err) = store.record(rec) {
            last_err = Some(err);
        }
    }
    let flush_res = store.flush();
    lease.release().ok();
    flush_res?;
    if let Some(err) = last_err {
        return Err(err);
    }
    Ok(())
}

/// Reads the aggregated `"all"` usage summary from `<agentDir>/usage.json`.
pub fn usage_summary(agent_dir: &Path) -> Result<UsageSummary, String> {
    usage_summary_for_range(agent_dir, "all")
}

/// Computes the usage summary for `range` (`"24h"`, `"7d"`, `"30d"`, `"all"`, etc.).
pub fn usage_summary_for_range(agent_dir: &Path, range: &str) -> Result<UsageSummary, String> {
    open_usage_store(agent_dir).summary(range)
}

fn is_provider_api_key_env(name: &str) -> bool {
    BUILTIN_PROVIDERS.iter().any(|p| api_key_env_vars(p.id).is_some_and(|vars| vars.contains(&name)))
}

fn raw_env_pairs(env: &EnvSnapshot) -> Vec<(String, String)> {
    env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

fn coding_tool_env(env: &EnvSnapshot) -> Vec<(String, String)> {
    let mut pairs = agent_run_command_env(env);
    pairs.retain(|(k, _)| {
        let upper = k.to_ascii_uppercase();
        !is_provider_api_key_env(&upper)
            && !(upper.ends_with("_API_KEY")
                || upper.ends_with("_SECRET")
                || upper.ends_with("_SECRET_KEY")
                || upper.ends_with("_PASSWORD"))
    });
    if !pairs.iter().any(|(k, _)| k == "PATH") {
        let path = EnvSnapshot::capture_all().get("PATH").unwrap_or("/usr/bin:/bin:/usr/sbin:/sbin").to_owned();
        pairs.push(("PATH".to_owned(), path));
    }
    pairs
}

fn normalize_lexical_join(root: &Path, supplied: &str) -> PathBuf {
    let mut out = if Path::new(supplied).is_absolute() { PathBuf::new() } else { root.to_path_buf() };
    for comp in Path::new(supplied).components() {
        match comp {
            Component::RootDir => out.push(Path::new("/")),
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// Enforces `packages/cli/src/workspace-coding-tools.ts` `assertReadPath`: containment inside
/// `root`, `.env` secret refusal, and protected credential file/directory refusal.
pub fn assert_workspace_read_path(root: &Path, candidate: &Path) -> Result<(), String> {
    let local =
        candidate.strip_prefix(root).map_err(|_| "The requested read is outside the workspace folder.".to_owned())?;
    let local_str = local.to_string_lossy().replace('\\', "/");
    if local_str.is_empty() {
        return Ok(());
    }
    if is_environment_secret_path(&local_str) {
        return Err("Reading .env files is disabled to keep workspace secrets out of model context.".to_owned());
    }
    let kind = match fs::metadata(candidate) {
        Ok(meta) if meta.is_dir() => ProtectedPathFinalKind::Directory,
        Ok(meta) if meta.is_file() => ProtectedPathFinalKind::File,
        _ => ProtectedPathFinalKind::Unknown,
    };
    if is_protected_credential_path(&local_str, kind) {
        return Err("Reading credential files is disabled to keep workspace secrets out of model context.".to_owned());
    }
    Ok(())
}

/// Validates a user/model-supplied path argument for read tools (`read_file`, `list_dir`, `grep`)
/// against BOTH the lexical workspace root and the canonical workspace root (catching absolute
/// paths, `..`, symlinks leading outside, `.env`, and protected credential paths).
fn validate_supplied_read_path(lexical_root: &Path, canonical_root: &Path, supplied: &str) -> Result<(), String> {
    let lexical_target = normalize_lexical_join(lexical_root, supplied);
    assert_workspace_read_path(lexical_root, &lexical_target)?;
    if let Ok(canonical_target) = fs::canonicalize(&lexical_target) {
        assert_workspace_read_path(canonical_root, &canonical_target)?;
    }
    Ok(())
}

/// Optional pre-stat hook run before credential prechecks on read tools (`read_file`, `list_dir`,
/// `grep`), receiving the target path and the live [`ApprovalAbortSignal`].
pub type CliReadPrecheckHook = Arc<dyn Fn(&Path, Option<&ApprovalAbortSignal>) -> Result<(), String> + Send + Sync>;

/// Builds the real workspace coding tools (`read_file`, `list_dir`, `glob`, `grep`, `edit_file`,
/// `write_file`, `run_command`) confined to `cwd` with the CLI credential-read and canonical
/// containment policy (`packages/cli/src/workspace-coding-tools.ts`).
pub fn cli_workspace_coding_tools(
    cwd: &Path,
    pinned: Option<&CanonicalDirectoryIdentity>,
    read_only: bool,
    env: &EnvSnapshot,
) -> Result<Vec<ToolSpec>, String> {
    cli_workspace_coding_tools_with_precheck(cwd, pinned, read_only, env, None)
}

/// Builds the real workspace coding tools with an optional pre-stat read-precheck hook invoked with
/// the live [`ApprovalAbortSignal`] before credential validation.
pub fn cli_workspace_coding_tools_with_precheck(
    cwd: &Path,
    pinned: Option<&CanonicalDirectoryIdentity>,
    read_only: bool,
    env: &EnvSnapshot,
    read_precheck: Option<CliReadPrecheckHook>,
) -> Result<Vec<ToolSpec>, String> {
    let lexical_root = std::path::absolute(cwd).map_err(|e| format!("Invalid workspace folder: {e}"))?;
    let canonical_root = fs::canonicalize(&lexical_root).map_err(|e| format!("Invalid workspace folder: {e}"))?;
    let canonical_for_fence = canonical_root.clone();
    let fence: AssertReadPath = Arc::new(move |target: &Path| assert_workspace_read_path(&canonical_for_fence, target));

    let mut options = CodingToolsOptions::new(coding_tool_env(env), Arc::new(SystemClock::new()));
    options.assert_read_path = Some(fence);

    let raw_tools = if let Some(pin) = pinned {
        let expected = PinnedWorkspaceIdentity {
            device: pin.device.to_string(),
            inode: pin.inode.to_string(),
            canonical: Some(pin.canonical_path.to_string_lossy().into_owned()),
            birthtime: None,
        };
        build_pinned_coding_tools(&lexical_root, options, Some(&expected)).map_err(|e| e.message)?
    } else {
        build_coding_tools(&lexical_root, options)
    };

    let mut out = Vec::with_capacity(raw_tools.len());
    for mut spec in raw_tools {
        if read_only && !matches!(spec.name.as_str(), "read_file" | "list_dir" | "glob" | "grep") {
            continue;
        }
        if matches!(spec.name.as_str(), "read_file" | "list_dir" | "grep") {
            let inner_exec = Arc::clone(&spec.execute);
            let lex = lexical_root.clone();
            let can = canonical_root.clone();
            let hook = read_precheck.clone();
            spec.execute = Arc::new(move |call, signal| {
                if signal.is_some_and(ApprovalAbortSignal::aborted) {
                    return Err(aiden_tools::seam::ToolError::new("Tool call aborted."));
                }
                if let Some(supplied) = call.arguments.get("path").and_then(Value::as_str) {
                    if let Some(ref precheck) = hook {
                        let candidate = if Path::new(supplied).is_absolute() {
                            PathBuf::from(supplied)
                        } else {
                            lex.join(supplied)
                        };
                        precheck(&candidate, signal).map_err(aiden_tools::seam::ToolError::new)?;
                    }
                    if signal.is_some_and(ApprovalAbortSignal::aborted) {
                        return Err(aiden_tools::seam::ToolError::new("Tool call aborted."));
                    }
                    validate_supplied_read_path(&lex, &can, supplied).map_err(aiden_tools::seam::ToolError::new)?;
                }
                inner_exec(call, signal)
            });
        }
        out.push(spec);
    }
    Ok(out)
}

fn tool_spec_to_declaration(spec: &ToolSpec) -> Tool {
    Tool {
        name: spec.name.clone(),
        description: spec.description.clone(),
        parameters: spec.parameters.clone(),
        constrained_sampling: None,
    }
}

fn bridge_cancel_to_abort(cancel: &CancellationToken) -> (ApprovalAbortSignal, tokio::task::JoinHandle<()>) {
    let signal = ApprovalAbortSignal::new();
    if cancel.is_cancelled() {
        signal.abort();
    }
    let sig_c = signal.clone();
    let tok_c = cancel.clone();
    let task = tokio::spawn(async move {
        tok_c.cancelled().await;
        sig_c.abort();
    });
    (signal, task)
}

fn bridge_cancel_to_signal(cancel: &CancellationToken) -> (CancelSignal, tokio::task::JoinHandle<()>) {
    let signal = CancelSignal::new();
    if cancel.is_cancelled() {
        signal.cancel();
    }
    let sig_c = signal.clone();
    let tok_c = cancel.clone();
    let task = tokio::spawn(async move {
        tok_c.cancelled().await;
        sig_c.cancel();
    });
    (signal, task)
}

/// Returns `true` when `rel_path` (resolved relative to `workspace_root`) targets a protected
/// agent config or hook file (`aiden_tools::coding::is_protected_agent_config_path`).
pub fn daemon_write_targets_protected_config(workspace_root: &Path, rel_path: &str) -> bool {
    let rel_path = rel_path.strip_prefix('@').unwrap_or(rel_path);
    let full = if Path::new(rel_path).is_absolute() { PathBuf::from(rel_path) } else { workspace_root.join(rel_path) };
    is_protected_agent_config_path(rel_path) || is_protected_agent_config_path(&full.to_string_lossy())
}

struct McpDisconnectGuard(Option<Arc<McpManager>>);

impl Drop for McpDisconnectGuard {
    fn drop(&mut self) {
        if let Some(mgr) = self.0.take() {
            let ids: Vec<String> = mgr.configured_servers().into_iter().map(|s| s.id).collect();
            if !ids.is_empty() {
                std::thread::spawn(move || {
                    for id in ids {
                        mgr.disconnect(&id);
                    }
                });
            }
        }
    }
}

struct ToolCallExecution {
    text: String,
    details: Option<Value>,
    is_error: bool,
    stop_turn: bool,
}

impl ToolCallExecution {
    fn ok(text: String) -> Self {
        Self { text, details: None, is_error: false, stop_turn: false }
    }

    fn err(text: String) -> Self {
        Self { text, details: None, is_error: true, stop_turn: false }
    }
}

fn parse_cli_mcp_servers(value: &Value) -> Vec<aiden_mcp::server::McpServer> {
    if let Some(items) = value.as_array().or_else(|| value.get("servers").and_then(Value::as_array)) {
        let mut wrapper = Object::new();
        wrapper.insert("mcpServers", Value::Array(items.clone()));
        return load_mcp_servers_from_value(&Value::Object(wrapper));
    }
    load_mcp_servers_from_value(value)
}

/// Creates a shared [`McpManager`] pool bound to `<agentDir>/aiden-mcp.json` so daemon surfaces
/// (such as scheduled runs) reuse live MCP stdio connections instead of spawning fresh child
/// processes per run.
pub fn shared_cli_mcp_manager(agent_dir: &Path, env: &EnvSnapshot) -> Arc<McpManager> {
    let mcp_path = agent_dir.join("aiden-mcp.json");
    let mcp_path_c = mcp_path.clone();
    let manager = McpManager::new(
        Arc::new(move || {
            read_json_optional(&mcp_path_c).ok().flatten().map(|v| parse_cli_mcp_servers(&v)).unwrap_or_default()
        }),
        agent_dir.join("mcp-stdio-approvals.json"),
        env.clone(),
        Arc::new(SystemClock::new()),
    )
    .with_cli_config_launches();
    Arc::new(manager)
}

fn load_cli_mcp_manager(agent_dir: &Path, env: &EnvSnapshot) -> Option<Arc<McpManager>> {
    let mcp_path = agent_dir.join("aiden-mcp.json");
    let value = read_json_optional(&mcp_path).ok().flatten()?;
    let servers = parse_cli_mcp_servers(&value);
    if !servers.iter().any(|s| s.enabled) {
        return None;
    }
    Some(shared_cli_mcp_manager(agent_dir, env))
}

// ===========================================================================
// 10c. Storage ports for DaemonChats (trait boundaries instead of test hooks)
// ===========================================================================

/// Persistence port for chat message appends and session file removal.
pub trait DaemonStoragePort: Send + Sync {
    /// Appends `message` to `chat_id` in `store`.
    fn append_chat_message(
        &self,
        store: &ChatStore,
        chat_id: &str,
        message: &Value,
        meta: AppendMeta<'_>,
    ) -> Result<Object, String>;

    /// Removes the session journal file at `path` (succeeding if already absent).
    fn remove_session_file(&self, path: &Path) -> Result<(), String>;
}

/// Default filesystem-backed [`DaemonStoragePort`].
pub struct DiskDaemonStorage;

impl DaemonStoragePort for DiskDaemonStorage {
    fn append_chat_message(
        &self,
        store: &ChatStore,
        chat_id: &str,
        message: &Value,
        meta: AppendMeta<'_>,
    ) -> Result<Object, String> {
        store.append_message(chat_id, message, meta).map_err(|e| e.to_string())
    }

    fn remove_session_file(&self, path: &Path) -> Result<(), String> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }
}

/// Maximum number of settled per-stream run journals retained in memory for post-completion
/// inspection (`read_run_journal`), matching `HostRunRegistry::DEFAULT_MAX_RUNS`.
const MAX_RETAINED_RUN_JOURNALS: usize = 128;

/// Retention window for settled per-stream run journals (10 minutes, matching `HostRunRegistry`).
const RUN_JOURNAL_RETENTION_MS: i64 = 10 * 60 * 1_000;

/// Diagnostic callback invoked for non-fatal background errors (e.g. usage write or compaction
/// failures); defaults to `eprintln!("aiden-server: {msg}")`.
pub type DiagnosticLogger = Arc<dyn Fn(&str) + Send + Sync>;

/// Configuration and injected ports for [`DaemonChats::with_options`].
pub struct DaemonChatsOptions {
    /// Environment snapshot used for settings, tools, and transport resolution.
    pub env: EnvSnapshot,
    /// Persistence port for chat message appends and session file cleanup.
    pub storage: Arc<dyn DaemonStoragePort>,
    /// Provider/tool inactivity ceiling for the generation watchdog (default 5 minutes).
    pub watchdog_inactivity: Duration,
    /// Total turn duration ceiling for the generation watchdog (default 6 hours).
    pub watchdog_max_duration: Duration,
    /// Optional diagnostic logger for background failures (defaults to stderr).
    pub on_diagnostic: Option<DiagnosticLogger>,
    /// Optional explicit background cache-warmer sleep interval for deterministic testing.
    #[doc(hidden)]
    pub warming_delay_override: Option<Duration>,
    /// Maximum number of settled run journals retained before oldest entries are pruned.
    #[doc(hidden)]
    pub max_retained_run_journals: usize,
}

impl Default for DaemonChatsOptions {
    fn default() -> Self {
        Self {
            env: EnvSnapshot::from_pairs(Vec::<(String, String)>::new()),
            storage: Arc::new(DiskDaemonStorage),
            watchdog_inactivity: Duration::from_millis(GENERATION_WATCHDOG_INACTIVITY_MS),
            watchdog_max_duration: Duration::from_millis(GENERATION_WATCHDOG_MAX_DURATION_MS),
            on_diagnostic: None,
            warming_delay_override: None,
            max_retained_run_journals: MAX_RETAINED_RUN_JOURNALS,
        }
    }
}

struct RunJournalEntry {
    chat_id: String,
    events: Vec<Value>,
    settled_at_ms: Option<i64>,
    settled_seq: u64,
}

static NEXT_WARMER_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_JOURNAL_SETTLE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Live handle for a background idle cache warmer task attached to a settled chat.
struct IdleWarmerHandle {
    id: u64,
    document_id: String,
    cancel: CancellationToken,
}

/// Live handle for a background streaming cache warmer task attached to an active turn.
struct StreamingWarmerHandle {
    cancel: CancellationToken,
}

struct StreamingWarmerParams {
    chat_id: String,
    provider_id: String,
    model_id: String,
    replay_context: Context,
    replay_options: SimpleStreamOptions,
    delay_ms: u64,
    parent_cancel: CancellationToken,
}

struct IdleWarmerParams {
    chat_id: String,
    document_id: String,
    provider_id: String,
    model_id: String,
    settled_updated_at: Option<f64>,
    settled_msg_count: usize,
    settled_model: Option<String>,
    replay_context: Context,
    replay_options: SimpleStreamOptions,
    stable_head: Option<String>,
    told_facts_in_request: Vec<String>,
    workspace_root: Option<PathBuf>,
    delay_ms: u64,
}

struct TurnExecutionState<'a, F> {
    stream_id: &'a str,
    params: &'a DaemonTurnStartParams,
    owner: &'a DaemonTurnOwnerClient,
    run: &'a Arc<DaemonGenerationRun>,
    watchdog: &'a GenerationWatchdog,
    timeline: &'a mut GenerationTimelineProjector,
    content: &'a mut String,
    produced: &'a mut Vec<AssistantMessage>,
    ui_visuals: &'a mut Vec<(String, ChatUiVisualV1)>,
    send: &'a F,
}

struct TurnExecutionOutput {
    model: Model,
    attended_idle_warm: bool,
    told_facts_in_req: Vec<String>,
    workspace_root: Option<PathBuf>,
    last_ctx: Option<Context>,
    last_opts: Option<SimpleStreamOptions>,
    stable_head: Option<String>,
    last_prompt_tokens: Option<u64>,
}

struct ToolCallContext<'a, F> {
    stream_id: &'a str,
    params: &'a DaemonTurnStartParams,
    owner: &'a DaemonTurnOwnerClient,
    run: &'a Arc<DaemonGenerationRun>,
    timeline: &'a mut GenerationTimelineProjector,
    workspace: &'a CliWorkspace,
    pinned_workspace: Option<&'a CanonicalDirectoryIdentity>,
    bot_runtime: Option<&'a DaemonBotRuntime>,
    surface_hooks: Option<&'a SurfaceHooks>,
    coding_tools: &'a [ToolSpec],
    extra_agent_tools: &'a [Arc<dyn AgentTool>],
    tc: &'a ToolCall,
    args_val: &'a Value,
    has_workspace_access: bool,
    unattended: bool,
    messages: &'a [Message],
    ui_visuals: &'a mut Vec<(String, ChatUiVisualV1)>,
    send: &'a F,
}

/// RAII cleanup guard ensuring a mid-turn panic, error, or task abort ALWAYS releases chat custody,
/// activity state, host run state, and the cross-process session lease.
struct TurnCleanupGuard {
    daemon: Arc<DaemonChats>,
    chat_id: String,
    stream_id: String,
    run: Arc<DaemonGenerationRun>,
    session_lease: Option<FileLease>,
    released: bool,
}

impl TurnCleanupGuard {
    fn finish(mut self) {
        self.cleanup();
    }

    fn cleanup(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if let Some(h) = lock(&self.daemon.streaming_warmers).remove(&self.chat_id) {
            h.cancel.cancel();
        }
        let cid = if !self.chat_id.is_empty() {
            self.chat_id.clone()
        } else {
            chat_id_of(&self.run, &self.daemon, &self.stream_id)
        };
        if self.daemon.turns.release(&cid, &self.run) {
            self.daemon.activity.settle(&self.stream_id).ok();
            self.daemon.runs.settle(&self.stream_id);
        }
        self.daemon.settle_and_prune_run_journal(&self.stream_id);
        if let Some(lease) = self.session_lease.take() {
            lease.release().ok();
        }
        self.run.mark_released();
    }
}

impl Drop for TurnCleanupGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Port linking [`DaemonChats`] with `CliBackgroundSubagents` (`daemon-chats.ts:219-246`).
pub trait BackgroundSubagentsPort: Send + Sync {
    /// Returns whether `chat_id` has any active background subagent runs.
    fn has_active_runs_for_chat(&self, chat_id: &str) -> bool;
    /// Quiets background completion wake notices after a user stop (`quietChat`).
    fn quiet_chat(&self, chat_id: &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>;
    /// Resumes background completion wake notices when a user turn starts (`resumeChat`).
    fn resume_chat(&self, chat_id: &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>;
    /// Cancels active background subagents for `chat_id` on chat deletion (`cancelChat`).
    fn cancel_chat(&self, chat_id: &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>;
    /// Purges all persisted background subagent records, transcripts, and overflows for `chat_id`.
    fn delete_chat(
        &self,
        chat_id: &str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>>;
}

/// Removes persisted Bot subagent history under `<agentDir>/bot-subagent-history/<sha256(chat_id)>`
/// (`deleteCliBotSubagentHistory`).
pub fn delete_cli_bot_subagent_history(agent_dir: &Path, chat_id: &str) -> Result<(), String> {
    let mut hasher = Sha256::new();
    hasher.update(chat_id.as_bytes());
    let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let dir = agent_dir.join("bot-subagent-history").join(digest);
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed to remove Bot subagent history {}: {err}", dir.display())),
    }
}

/// Complete headless daemon chat orchestrator (`createDaemonChats`).
pub struct DaemonChats {
    agent_dir: PathBuf,
    root: PathBuf,
    /// Durable chat store under `<agentDir>/daemon-chats`.
    pub chat_store: Arc<ChatStore>,
    /// Chat activity registry.
    pub activity: Arc<ChatActivityRegistry>,
    /// Host run registry + run journal.
    pub runs: Arc<HostRunRegistry>,
    /// Turn admission.
    pub admission: ChatTurnAdmission,
    /// Chat deletion gate.
    pub deletion: Arc<ChatDeletionGate>,
    /// Turn custody owner.
    pub turns: Arc<DaemonTurnOwner<DaemonGenerationRun>>,
    /// Daemon approvals coordinator.
    pub approvals: Arc<DaemonApprovals>,
    /// Bounded journal of events per stream id (for `runs.read(streamId)`).
    run_journals: Arc<Mutex<HashMap<String, RunJournalEntry>>>,
    /// Maximum number of settled run journals retained before oldest entries are evicted.
    max_retained_run_journals: usize,
    /// Interrupted chat deletions loaded from `daemon-chat-deletions.json`.
    interrupted: Arc<Mutex<HashMap<String, OwnedChatDeletionRelease>>>,
    /// Fatal error when `daemon-chat-deletions.json` is corrupt.
    deletion_record_failure: Option<String>,
    /// Per-chat memory facts told via the always-on prompt.
    memory_facts_told: Arc<Mutex<HashMap<String, HashSet<String>>>>,
    /// Per-chat cached session prefix for cached-prefix compaction.
    session_prefixes: Arc<Mutex<HashMap<String, CachedSessionPrefix>>>,
    /// Active background idle warmers by chat id.
    idle_warmers: Arc<Mutex<HashMap<String, IdleWarmerHandle>>>,
    /// Active background streaming warmers by chat id.
    streaming_warmers: Arc<Mutex<HashMap<String, StreamingWarmerHandle>>>,
    /// Shutdown cancellation token shared by all background warmers.
    warmers_shutdown: CancellationToken,
    /// Optional constructor-injected warmer delay override for deterministic tests.
    warming_delay_override: Option<Duration>,
    /// Optional Bot runtime.
    bots: Arc<Mutex<Option<DaemonBotRuntime>>>,
    /// Optional HookService for workspace hooks.
    hook_service: Arc<Mutex<Option<Arc<HookService>>>>,
    /// Optional background subagent runtime coupled to busy/stop/delete/start lifecycle.
    background_subagents: Arc<Mutex<Option<Arc<dyn BackgroundSubagentsPort>>>>,
    /// Serializes reads/writes to `daemon-chat-deletions.json`.
    deletion_tombstones_lock: Arc<Mutex<()>>,
    /// Storage port for message writes and session cleanup.
    storage: Arc<dyn DaemonStoragePort>,
    /// Generation watchdog inactivity window.
    watchdog_inactivity: Duration,
    /// Generation watchdog maximum duration ceiling.
    watchdog_max_duration: Duration,
    /// Optional diagnostic logger for background failures.
    on_diagnostic: Option<DiagnosticLogger>,
    /// Environment snapshot used for settings/transport resolution.
    env: EnvSnapshot,
}

impl DaemonChats {
    /// Creates a daemon chats instance rooted at `agent_dir`.
    pub fn new(agent_dir: &Path) -> Arc<Self> {
        Self::with_options(agent_dir, DaemonChatsOptions::default())
    }

    /// Creates a daemon chats instance with an explicit [`EnvSnapshot`].
    pub fn with_env(agent_dir: &Path, env: EnvSnapshot) -> Arc<Self> {
        Self::with_options(agent_dir, DaemonChatsOptions { env, ..DaemonChatsOptions::default() })
    }

    /// Creates a daemon chats instance with explicit [`DaemonChatsOptions`].
    pub fn with_options(agent_dir: &Path, options: DaemonChatsOptions) -> Arc<Self> {
        let root = agent_dir.join("daemon-chats");
        fs::create_dir_all(&root).ok();
        crate::step_recaps::install();
        let chat_store = Arc::new(ChatStore::new(root.clone(), ChatStoreOptions::default()));
        let activity = Arc::new(ChatActivityRegistry::new());
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let clock_runs = Arc::clone(&clock);
        let runs = Arc::new(HostRunRegistry::new(Arc::new(move || clock_runs.now_ms() as f64)));
        let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
        let deletion = Arc::new(ChatDeletionGate::new());

        let tombstones_path = agent_dir.join("daemon-chat-deletions.json");
        let mut interrupted_map = HashMap::new();
        let mut deletion_record_failure = None;
        match read_json_optional(&tombstones_path) {
            Ok(None) => {}
            Ok(Some(Value::Array(items))) => {
                let mut valid = true;
                for item in &items {
                    if let Some(id) = item.as_str() {
                        if !interrupted_map.contains_key(id)
                            && let Ok(rel) = deletion.begin_owned(id)
                        {
                            interrupted_map.insert(id.to_owned(), rel);
                        }
                    } else {
                        valid = false;
                        break;
                    }
                }
                if !valid {
                    deletion_record_failure = Some(format!(
                        "Could not read unfinished chat deletions: {} is not a list of chat ids.",
                        tombstones_path.display()
                    ));
                }
            }
            Ok(Some(_)) => {
                deletion_record_failure = Some(format!(
                    "Could not read unfinished chat deletions: {} is not a list of chat ids.",
                    tombstones_path.display()
                ));
            }
            Err(err) => {
                deletion_record_failure = Some(format!("Could not read unfinished chat deletions: {err}"));
            }
        }

        let deletion_for_owner = Arc::clone(&deletion);
        let has_record_failure = deletion_record_failure.is_some();
        let turns = Arc::new(DaemonTurnOwner::new(
            admission.clone(),
            Arc::new(move |chat_id| has_record_failure || deletion_for_owner.is_deleting(chat_id)),
            Some(3),
        ));

        let activity_raised = Arc::clone(&activity);
        let activity_resolved = Arc::clone(&activity);
        let runs_resolved = Arc::clone(&runs);
        let approvals = Arc::new(DaemonApprovals::new(DaemonApprovalsOptions {
            raised: Arc::new(move |prompt| activity_raised.request_attention(&prompt.approval_id, &prompt.stream_id)),
            resolved: Arc::new(move |id, decision| {
                runs_resolved
                    .resolve_attention(id, Some(HostRunPromptResolution::Approval { decision: decision.as_str() }));
                activity_resolved.resolve_attention(id).ok();
            }),
            expiry_ms: 300_000,
        }));

        Arc::new(Self {
            agent_dir: agent_dir.to_path_buf(),
            root,
            chat_store,
            activity,
            runs,
            admission,
            deletion,
            turns,
            approvals,
            run_journals: Arc::default(),
            max_retained_run_journals: options.max_retained_run_journals,
            interrupted: Arc::new(Mutex::new(interrupted_map)),
            deletion_record_failure,
            memory_facts_told: Arc::default(),
            session_prefixes: Arc::default(),
            idle_warmers: Arc::default(),
            streaming_warmers: Arc::default(),
            warmers_shutdown: CancellationToken::new(),
            warming_delay_override: options.warming_delay_override,
            bots: Arc::default(),
            hook_service: Arc::default(),
            background_subagents: Arc::default(),
            deletion_tombstones_lock: Arc::default(),
            storage: options.storage,
            watchdog_inactivity: options.watchdog_inactivity,
            watchdog_max_duration: options.watchdog_max_duration,
            on_diagnostic: options.on_diagnostic,
            env: options.env,
        })
    }

    fn log_diagnostic(&self, message: &str) {
        if let Some(cb) = &self.on_diagnostic {
            cb(message);
        } else {
            eprintln!("aiden-server: {message}");
        }
    }

    /// Agent directory path.
    pub fn agent_dir(&self) -> &Path {
        &self.agent_dir
    }

    /// Builds a live [`RemoteModels`] (`impl ModelsPort`) for this daemon's `agent_dir` and `env`.
    pub fn remote_models(&self) -> RemoteModels {
        cli_remote_models(self.agent_dir.clone(), self.env.clone())
    }

    /// Projects the currently available models into the Aiden Remote `{ providers, defaults }` format.
    pub fn project_remote_models(&self) -> Result<Value, String> {
        self.remote_models().list().map_err(|e| e.to_string())
    }

    /// Path to `chat_id`'s Pi v4 JSONL session journal (`<root>/journals/<sha256(id)>.jsonl`).
    pub fn session_path(&self, chat_id: &str) -> PathBuf {
        let digest = Sha256::digest(chat_id.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        self.root.join("journals").join(format!("{hex}.jsonl"))
    }

    /// Registers an activity change listener.
    pub fn on_activity_change(&self, listener: ActivityListener) -> Box<dyn FnOnce() + Send> {
        self.activity.on_change(listener)
    }

    /// Installs a Bot runtime.
    pub fn set_bots(&self, runtime: DaemonBotRuntime) {
        *lock(&self.bots) = Some(runtime);
    }

    /// Installs a HookService (approved workspace/global hooks).
    pub fn set_hook_service(&self, service: Arc<HookService>) {
        *lock(&self.hook_service) = Some(service);
    }

    /// Returns journal events recorded for `stream_id`.
    pub fn read_run_journal(&self, stream_id: &str) -> Vec<Value> {
        lock(&self.run_journals).get(stream_id).map(|entry| entry.events.clone()).unwrap_or_default()
    }

    /// Number of per-stream run journals currently retained in memory.
    pub fn retained_run_journal_count(&self) -> usize {
        lock(&self.run_journals).len()
    }

    fn settle_and_prune_run_journal(&self, stream_id: &str) {
        let now_ms = SystemClock::new().now_ms();
        let mut journals = lock(&self.run_journals);
        if let Some(entry) = journals.get_mut(stream_id)
            && entry.settled_at_ms.is_none()
        {
            entry.settled_at_ms = Some(now_ms);
            entry.settled_seq = NEXT_JOURNAL_SETTLE_SEQ.fetch_add(1, Ordering::SeqCst);
        }
        let cutoff = now_ms - RUN_JOURNAL_RETENTION_MS;
        journals.retain(|_, entry| entry.settled_at_ms.is_none_or(|ts| ts >= cutoff));
        let max_settled = self.max_retained_run_journals;
        loop {
            let settled_count = journals.values().filter(|entry| entry.settled_at_ms.is_some()).count();
            if settled_count <= max_settled {
                break;
            }
            let oldest = journals
                .iter()
                .filter(|(_, entry)| entry.settled_at_ms.is_some())
                .min_by_key(|(_, entry)| entry.settled_seq)
                .map(|(k, _)| k.clone());
            let Some(victim) = oldest else { break };
            journals.remove(&victim);
        }
    }

    /// Opens an existing Pi v4 JSONL session journal for `chat_id`, or creates a new one at
    /// [`Self::session_path`]. Write/parse errors are surfaced to the caller.
    fn open_or_create_session(&self, chat_id: &str, cwd: &str) -> Result<JournalSession, String> {
        let path = self.session_path(chat_id);
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let ids: Arc<dyn IdSource> = Arc::new(RandomIds);
        if path.exists() {
            JournalSession::open(&path, clock, ids).map_err(|e| e.0)
        } else {
            let now_ms = clock.now_ms() as f64;
            JournalSession::create(&path, chat_id, cwd, now_ms, Some(json!({ "chatId": chat_id })), clock, ids)
                .map_err(|e| e.0)
        }
    }

    /// Returns compaction summary strings stored in `chat_id`'s Pi v4 JSONL journal.
    pub fn compaction_summaries(&self, chat_id: &str) -> Vec<String> {
        let path = self.session_path(chat_id);
        if !path.exists() {
            return Vec::new();
        }
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let ids: Arc<dyn IdSource> = Arc::new(RandomIds);
        let Ok(session) = JournalSession::open(&path, clock, ids) else {
            return Vec::new();
        };
        let Some(branch) = session.branch_blocking() else {
            return Vec::new();
        };
        branch
            .into_iter()
            .filter_map(|entry| match entry.kind {
                EntryKind::Compaction { summary, .. } => Some(summary),
                _ => None,
            })
            .collect()
    }

    /// Returns whether `chat_id` currently has an active background idle cache warmer.
    pub fn is_keeping_chat_warm(&self, chat_id: &str) -> bool {
        lock(&self.idle_warmers).get(chat_id).is_some_and(|w| !w.cancel.is_cancelled())
    }

    /// Returns how many active streaming refresh timers are armed for `chat_id`.
    pub fn streaming_warmers_armed(&self, chat_id: &str) -> usize {
        usize::from(lock(&self.streaming_warmers).get(chat_id).is_some_and(|w| !w.cancel.is_cancelled()))
    }

    /// Returns how many active idle refresh timers are armed for `chat_id`.
    pub fn idle_warmers_armed(&self, chat_id: &str) -> usize {
        usize::from(self.is_keeping_chat_warm(chat_id))
    }

    fn cancel_idle_warmer(&self, chat_id: &str) {
        if let Some(prev) = lock(&self.idle_warmers).remove(chat_id) {
            prev.cancel.cancel();
        }
    }

    fn cancel_streaming_warmer(&self, chat_id: &str) {
        if let Some(prev) = lock(&self.streaming_warmers).remove(chat_id) {
            prev.cancel.cancel();
        }
    }

    /// Clears told facts, cancels any idle warmer, drops cached prefix, and removes settled run
    /// journals for a deleted chat (`forgetMemoryFactsTold`).
    pub fn forget_memory_facts_told(&self, chat_id: &str) {
        lock(&self.memory_facts_told).remove(chat_id);
        self.cancel_idle_warmer(chat_id);
        lock(&self.session_prefixes).remove(chat_id);
        lock(&self.run_journals).retain(|_, entry| entry.chat_id != chat_id);
    }

    /// Ends idle warming for every chat attended by `device_id` (`releaseDeviceAttendance`).
    pub fn release_device_attendance(&self, device_id: &str) {
        let Ok(prefix) = remote_device_document_prefix(device_id) else {
            return;
        };
        let mut map = lock(&self.idle_warmers);
        let to_cancel: Vec<String> =
            map.iter().filter(|(_, w)| w.document_id.starts_with(&prefix)).map(|(k, _)| k.clone()).collect();
        for chat_id in to_cancel {
            if let Some(handle) = map.remove(&chat_id) {
                handle.cancel.cancel();
            }
        }
    }

    /// Spawns a real background streaming cache-warming timer owned by the active turn.
    fn arm_streaming_warmer(self: &Arc<Self>, params: StreamingWarmerParams) {
        self.cancel_streaming_warmer(&params.chat_id);
        let delay = self.warming_delay_override.unwrap_or_else(|| Duration::from_millis(params.delay_ms));
        let cancel = params.parent_cancel.child_token();
        let cancel_bg = cancel.clone();
        lock(&self.streaming_warmers).insert(params.chat_id, StreamingWarmerHandle { cancel });
        let agent_dir = self.agent_dir.clone();
        let env = self.env.clone();
        let provider_id = params.provider_id;
        let model_id = params.model_id;
        let replay_context = params.replay_context;
        let replay_options = params.replay_options;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = cancel_bg.cancelled() => break,
                    () = tokio::time::sleep(delay) => {}
                }
                if cancel_bg.is_cancelled() {
                    break;
                }
                let mut opts = replay_options.clone();
                opts.max_tokens = Some(1.0);
                let ctx = replay_context.clone();
                let pid = provider_id.clone();
                let mid = model_id.clone();
                let dir = agent_dir.clone();
                let env_c = env.clone();
                let abort = AbortHandle::new();
                let abort_c = abort.clone();
                let cancel_req = cancel_bg.clone();
                let watch = tokio::spawn(async move {
                    cancel_req.cancelled().await;
                    abort_c.abort();
                });
                tokio::task::spawn_blocking(move || {
                    if let Ok(runtime) = CliModelRuntime::open_with_env(&dir, env_c)
                        && let Ok(resolved) = runtime.resolve_runtime_from_context(&pid, &mid)
                    {
                        resolved.stream_simple(&ctx, &opts, abort, None, None).ok();
                    }
                })
                .await
                .ok();
                watch.abort();
            }
        });
    }

    /// Spawns a real background idle cache-warming timer loop (up to [`IDLE_WARM_LIMIT`] refreshes)
    /// attached to a settled attended chat.
    fn arm_idle_warmer(self: &Arc<Self>, params: IdleWarmerParams) {
        let IdleWarmerParams {
            chat_id,
            document_id,
            provider_id,
            model_id,
            settled_updated_at,
            settled_msg_count,
            settled_model,
            replay_context,
            replay_options,
            stable_head,
            told_facts_in_request,
            workspace_root,
            delay_ms,
        } = params;
        self.cancel_idle_warmer(&chat_id);
        let delay = self.warming_delay_override.unwrap_or_else(|| Duration::from_millis(delay_ms));
        let warmer_id = NEXT_WARMER_ID.fetch_add(1, Ordering::SeqCst);
        let cancel = self.warmers_shutdown.child_token();
        let cancel_bg = cancel.clone();
        lock(&self.idle_warmers).insert(chat_id.clone(), IdleWarmerHandle { id: warmer_id, document_id, cancel });
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut refreshes_sent = 0usize;
            while refreshes_sent < IDLE_WARM_LIMIT {
                tokio::select! {
                    biased;
                    () = cancel_bg.cancelled() => break,
                    () = tokio::time::sleep(delay) => {}
                }
                if cancel_bg.is_cancelled() {
                    break;
                }
                let still_valid = this.idle_warmer_still_valid(
                    &chat_id,
                    settled_updated_at,
                    settled_msg_count,
                    settled_model.as_deref(),
                    &told_facts_in_request,
                    workspace_root.as_deref(),
                );
                if !still_valid {
                    break;
                }
                let mut opts = replay_options.clone();
                opts.max_tokens = Some(1.0);
                let ctx = replay_context.clone();
                let pid = provider_id.clone();
                let mid = model_id.clone();
                let dir = this.agent_dir.clone();
                let env_c = this.env.clone();
                let head = stable_head.clone();
                let abort = AbortHandle::new();
                let abort_c = abort.clone();
                let cancel_req = cancel_bg.clone();
                let watch = tokio::spawn(async move {
                    cancel_req.cancelled().await;
                    abort_c.abort();
                });
                tokio::task::spawn_blocking(move || {
                    if let Ok(runtime) = CliModelRuntime::open_with_env(&dir, env_c)
                        && let Ok(resolved) = runtime.resolve_runtime_from_context(&pid, &mid)
                    {
                        let on_payload: Option<Box<PayloadFn>> = head.map(|h| {
                            Box::new(move |payload: &Value, payload_model: &Model| {
                                with_prompt_cache_breakpoints_payload(
                                    payload,
                                    &payload_model.api,
                                    Some(h.as_str()),
                                    aiden_generation_core::prompt_cache::CacheModel {
                                        id: Some(&payload_model.id),
                                        name: Some(&payload_model.name),
                                    },
                                )
                            }) as Box<PayloadFn>
                        });
                        resolved.stream_simple(&ctx, &opts, abort, None, on_payload.as_deref()).ok();
                    }
                })
                .await
                .ok();
                watch.abort();
                refreshes_sent += 1;
            }
            let mut map = lock(&this.idle_warmers);
            if map.get(&chat_id).is_some_and(|h| h.id == warmer_id) {
                map.remove(&chat_id);
            }
        });
    }

    fn idle_warmer_still_valid(
        &self,
        chat_id: &str,
        settled_updated_at: Option<f64>,
        settled_msg_count: usize,
        settled_model: Option<&str>,
        told_facts_in_request: &[String],
        workspace_root: Option<&Path>,
    ) -> bool {
        if !profile_warms_caches(&self.agent_dir) {
            return false;
        }
        let Ok(Some(chat)) = self.chat_store.get(chat_id) else {
            return false;
        };
        let now_updated = chat.get("updatedAt").and_then(Value::as_f64);
        let now_count = chat.get("messages").and_then(Value::as_array).map_or(0, Vec::len);
        let now_model = chat.get("model").and_then(Value::as_str);
        if now_updated != settled_updated_at || now_count != settled_msg_count || now_model != settled_model {
            return false;
        }
        if !told_facts_in_request.is_empty() {
            let mem_on = memory_enabled_for(&self.agent_dir, workspace_root).unwrap_or(false);
            if !mem_on {
                return false;
            }
            let approved = self.approved_memory_facts(workspace_root);
            for told in told_facts_in_request {
                if !approved.iter().any(|a| a == told) {
                    return false;
                }
            }
        }
        true
    }

    fn memory_store(&self) -> MemoryStore {
        MemoryStore::new(self.agent_dir.join("memory"), Arc::new(SystemClock::new()))
    }

    fn approved_memory_facts(&self, workspace_root: Option<&Path>) -> Vec<String> {
        let Some(root) = workspace_root else {
            return Vec::new();
        };
        if !memory_enabled_for(&self.agent_dir, Some(root)).unwrap_or(false) {
            return Vec::new();
        }
        let scope = WriterMemoryScope::workspace(workspace_scope_id(root));
        let store = self.memory_store();
        let facts = store.always_on(&scope, 6).unwrap_or_default();
        facts.into_iter().map(|f| format!("- [memory:{}] {}", f.id, f.text)).collect()
    }

    /// Attaches the live [`BackgroundSubagentsPort`] (`daemon-chats.ts:219-246`).
    pub fn set_background_subagents(&self, port: Arc<dyn BackgroundSubagentsPort>) {
        *lock(&self.background_subagents) = Some(port);
    }

    /// Removes the Pi session journal file for `chat_id` (`journals/<sha256(chat_id)>.jsonl`).
    pub fn remove_session_journal(&self, chat_id: &str) -> Result<(), String> {
        let session = self.session_path(chat_id);
        self.storage.remove_session_file(&session)
    }

    /// Records `chat_id` in `daemon-chat-deletions.json` before purging private chat stores so
    /// crashes leave a tombstone for [`Self::recover_chat_deletions`].
    pub fn record_chat_deletion_tombstone(&self, chat_id: &str) -> Result<(), String> {
        let _guard = lock(&self.deletion_tombstones_lock);
        let tombstones_path = self.agent_dir.join("daemon-chat-deletions.json");
        let mut ids: Vec<String> = read_json_optional(&tombstones_path)?
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        if !ids.iter().any(|existing| existing == chat_id) {
            ids.push(chat_id.to_owned());
        }
        let encoded: Vec<Value> = ids.into_iter().map(Value::from).collect();
        atomic_json(&tombstones_path, &Value::Array(encoded))
    }

    /// Clears `chat_id` from `daemon-chat-deletions.json` once deletion cleanup has landed.
    pub fn clear_chat_deletion_tombstone(&self, chat_id: &str) -> Result<(), String> {
        let _guard = lock(&self.deletion_tombstones_lock);
        let tombstones_path = self.agent_dir.join("daemon-chat-deletions.json");
        let ids: Vec<String> = read_json_optional(&tombstones_path)?
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .filter(|existing| existing != chat_id)
            .collect();
        let encoded: Vec<Value> = ids.into_iter().map(Value::from).collect();
        atomic_json(&tombstones_path, &Value::Array(encoded))
    }

    /// Asserts that `daemon-chat-deletions.json` was readable at startup.
    pub fn assert_chat_deletions_readable(&self) -> Result<(), String> {
        if let Some(err) = &self.deletion_record_failure {
            return Err(err.clone());
        }
        Ok(())
    }

    /// Completes any chat deletions interrupted by a crash (`recoverChatDeletions`).
    pub async fn recover_chat_deletions(&self) -> Result<(), String> {
        self.assert_chat_deletions_readable()?;
        let ids: Vec<String> = lock(&self.interrupted).keys().cloned().collect();
        let bg = lock(&self.background_subagents).clone();
        for id in ids {
            let session = self.session_path(&id);
            self.storage.remove_session_file(&session)?;
            delete_cli_bot_subagent_history(&self.agent_dir, &id)?;
            if let Some(ref bg) = bg {
                bg.delete_chat(&id).await?;
            }
            if self.chat_store.get(&id).ok().flatten().is_some() {
                self.chat_store.remove(&id).map_err(|e| e.to_string())?;
            }
            self.clear_chat_deletion_tombstone(&id)?;
            self.forget_memory_facts_told(&id);
            if let Some(release) = lock(&self.interrupted).remove(&id) {
                release.release();
            }
        }
        Ok(())
    }

    /// Begins a turn reservation (`llmClient.beginChatTurn`).
    pub fn begin_chat_turn(&self, chat_id: &str, stream_id: &str, owner_id: &str) -> Option<DaemonTurnLease> {
        self.turns.begin(chat_id, stream_id, owner_id)
    }

    /// Whether `chat_id` is busy (`llmClient.isChatBusy`).
    pub fn is_chat_busy(&self, chat_id: &str) -> bool {
        self.turns.is_busy(chat_id)
            || lock(&self.background_subagents).as_ref().is_some_and(|bg| bg.has_active_runs_for_chat(chat_id))
    }

    /// Waits until `chat_id` is idle (`llmClient.waitForChatIdle`).
    pub async fn wait_for_chat_idle(&self, chat_id: &str) -> bool {
        self.turns.wait_for_idle(chat_id).await;
        true
    }

    /// Stops any reservation or running generation on `chat_id` (`llmClient.cancelChat`).
    pub async fn cancel_chat(&self, chat_id: &str, origin: &str) {
        self.admission.release_chat(chat_id);
        let bg = lock(&self.background_subagents).clone();
        if let Some(bg) = bg {
            if origin == "user_stop" {
                bg.quiet_chat(chat_id).await;
            } else if origin == "chat_deletion" {
                bg.cancel_chat(chat_id).await;
            }
        }
        if let Some(run) = self.turns.run(chat_id) {
            run.request_stop(Some(origin));
        }
    }

    /// Stops a run by `(stream_id, owner_id)` (`llmClient.cancel`).
    pub fn cancel(&self, stream_id: &str, owner_id: &str) -> bool {
        let Some((chat_id, run)) = self.turns.find_run(|r| r.stream_id() == stream_id && r.owner_id() == owner_id)
        else {
            return false;
        };
        self.admission.release_chat(&chat_id);
        if let Some(bg) = lock(&self.background_subagents).clone()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let cid = chat_id.clone();
            handle.spawn(async move {
                bg.quiet_chat(&cid).await;
            });
        }
        run.request_stop(Some("user_stop"));
        true
    }

    /// Stops any run by `stream_id` (`llmClient.cancelRun`).
    pub fn cancel_run(&self, stream_id: &str) -> bool {
        let Some((chat_id, run)) = self.turns.find_run(|r| r.stream_id() == stream_id) else {
            return false;
        };
        self.admission.release_chat(&chat_id);
        if let Some(bg) = lock(&self.background_subagents).clone()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let cid = chat_id.clone();
            handle.spawn(async move {
                bg.quiet_chat(&cid).await;
            });
        }
        run.request_stop(Some("user_stop"));
        true
    }

    /// Owner-scoped approval answer (`llmClient.approve`).
    pub fn approve(&self, approval_id: &str, decision: DaemonApprovalDecision, owner_id: &str) -> bool {
        self.approvals.approve(approval_id, decision, owner_id)
    }

    /// Host-scoped approval answer (`llmClient.approveAsHost`).
    pub fn approve_as_host(&self, approval_id: &str, decision: DaemonApprovalDecision) -> bool {
        self.approvals.approve_as_host(approval_id, decision)
    }

    /// Closes intake before the first await, cancels every background warmer and active chat with
    /// `application_shutdown`, and waits for all held chats to settle (`daemon.stop()`).
    pub async fn stop(&self) {
        self.warmers_shutdown.cancel();
        for (_, h) in lock(&self.idle_warmers).drain() {
            h.cancel.cancel();
        }
        for (_, h) in lock(&self.streaming_warmers).drain() {
            h.cancel.cancel();
        }
        let ids = self.turns.close_intake();
        self.admission.release_all();
        for id in &ids {
            self.cancel_chat(id, "application_shutdown").await;
        }
        for id in &ids {
            self.turns.wait_for_idle(id).await;
        }
    }

    fn append_chat_message(&self, chat_id: &str, message: &Value, meta: AppendMeta<'_>) -> Result<Object, String> {
        self.storage.append_chat_message(&self.chat_store, chat_id, message, meta)
    }

    fn record_journal_event(&self, chat_id: &str, stream_id: &str, channel: &str, payload: &Value) {
        let mut journals = lock(&self.run_journals);
        let entry = journals.entry(stream_id.to_owned()).or_insert_with(|| RunJournalEntry {
            chat_id: chat_id.to_owned(),
            events: Vec::new(),
            settled_at_ms: None,
            settled_seq: 0,
        });
        let event = match channel {
            "chat:done" => json!({ "type": "done", "terminal": true, "payload": payload }),
            "chat:error" => {
                let cancelled = payload.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
                json!({
                    "type": if cancelled { "cancelled" } else { "error" },
                    "terminal": true,
                    "payload": payload,
                })
            }
            "chat:delta" => json!({ "type": "delta", "terminal": false, "payload": payload }),
            "chat:approval" => json!({ "type": "approval", "terminal": false, "payload": payload }),
            _ => json!({ "type": channel, "terminal": false, "payload": payload }),
        };
        entry.events.push(event);
    }

    /// Starts a generation for a settled reservation (`llmClient.start`).
    pub async fn start(
        self: &Arc<Self>,
        stream_id: &str,
        params: DaemonTurnStartParams,
        owner: DaemonTurnOwnerClient,
    ) -> Result<bool, String> {
        if !self.turns.accepting()
            || owner.is_destroyed()
            || !self.admission.owns(&params.chat_id, stream_id, &owner.document_id)
        {
            return Ok(false);
        }

        if params.usage_source == "chat" && params.bot_audience_id.is_none() {
            let bg = lock(&self.background_subagents).clone();
            if let Some(bg) = bg {
                bg.resume_chat(&params.chat_id).await;
            }
        }

        let session_lease = match acquire_lease(&self.session_path(&params.chat_id)) {
            Ok(lease) => lease,
            Err(err) => {
                self.admission.release_matching(&params.chat_id, stream_id, &owner.document_id);
                return Err(err);
            }
        };

        let run = DaemonGenerationRun::new(stream_id, &owner.document_id, Some(params.workspace_id.clone()));
        let activity = Arc::clone(&self.activity);
        let runs = Arc::clone(&self.runs);
        let stream_owned = stream_id.to_owned();
        let chat_owned = params.chat_id.clone();

        let handoff_result = self.turns.handoff(
            &params.chat_id,
            stream_id,
            &owner.document_id,
            Arc::clone(&run),
            move || -> Result<(), String> {
                activity.begin(&stream_owned, &chat_owned)?;
                runs.begin(&stream_owned, &chat_owned, HostRunOrigin::Remote);
                Ok(())
            },
        );

        let handed_off = match handoff_result {
            Ok(ok) => ok,
            Err(err) => {
                // Registration failed partway: clean up custody, activity, runs, and session lease.
                self.turns.release(&params.chat_id, &run);
                self.admission.release_matching(&params.chat_id, stream_id, &owner.document_id);
                self.activity.settle(stream_id).ok();
                self.runs.settle(stream_id);
                session_lease.release().ok();
                run.mark_released();
                return Err(err);
            }
        };

        if !handed_off {
            session_lease.release().ok();
            return Ok(false);
        }

        let this = Arc::clone(self);
        let stream_id_owned = stream_id.to_owned();
        let chat_id_owned = params.chat_id.clone();
        tokio::spawn(async move {
            // RAII drop guard guarantees that even a mid-turn panic or task abort ALWAYS
            // releases custody, settles activity/runs, releases the OS flock, and wakes idle waiters.
            let cleanup = TurnCleanupGuard {
                daemon: Arc::clone(&this),
                chat_id: chat_id_owned,
                stream_id: stream_id_owned.clone(),
                run: Arc::clone(&run),
                session_lease: Some(session_lease),
                released: false,
            };
            this.perform_turn(&stream_id_owned, params, owner, Arc::clone(&run)).await;
            cleanup.finish();
        });
        Ok(true)
    }

    async fn perform_turn(
        self: &Arc<Self>,
        stream_id: &str,
        params: DaemonTurnStartParams,
        owner: DaemonTurnOwnerClient,
        run: Arc<DaemonGenerationRun>,
    ) {
        let run_for_inv = Arc::clone(&run);
        owner.on_invalidated(move || run_for_inv.request_stop(None));

        // Yield once so an immediate synchronous `cancel_chat` after `start` lands before any provider request.
        tokio::task::yield_now().await;

        let chat_id = params.chat_id.clone();
        // A new turn always ends the previous reply's idle warmer.
        self.cancel_idle_warmer(&chat_id);

        let send = |channel: &str, payload: Value| {
            self.record_journal_event(&chat_id, stream_id, channel, &payload);
            self.runs.publish(stream_id, channel, &payload);
            owner.send(channel, payload);
        };

        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let now_fn = {
            let c = Arc::clone(&clock);
            Box::new(move || c.now_ms() as f64)
        };
        let mut timeline = GenerationTimelineProjector::new(stream_id, Box::new(|_| {}), now_fn);

        let mut content = String::new();
        let mut produced: Vec<AssistantMessage> = Vec::new();
        let mut ui_visuals: Vec<(String, ChatUiVisualV1)> = Vec::new();
        let reply_id = format!("msg_{}", uuid::Uuid::new_v4().simple());

        // Generation watchdog: stops stalled providers/tools independently of total run lifetime.
        let run_for_wd = Arc::clone(&run);
        let watchdog = GenerationWatchdog::start(self.watchdog_inactivity, self.watchdog_max_duration, move |_| {
            run_for_wd.request_stop(None);
        });

        let outcome = self
            .execute_turn_body(TurnExecutionState {
                stream_id,
                params: &params,
                owner: &owner,
                run: &run,
                watchdog: &watchdog,
                timeline: &mut timeline,
                content: &mut content,
                produced: &mut produced,
                ui_visuals: &mut ui_visuals,
                send: &send,
            })
            .await;

        watchdog.dispose();
        self.cancel_streaming_warmer(&chat_id);

        // Always record usage for produced assistant messages, regardless of turn outcome.
        if !produced.is_empty() {
            let agent_dir_u = self.agent_dir.clone();
            let usage_src = params.usage_source.clone();
            let produced_u = produced.clone();
            match tokio::task::spawn_blocking(move || record_usages(&agent_dir_u, &usage_src, &produced_u)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    self.log_diagnostic(&format!("failed to record usage for chat {chat_id}: {err}"));
                }
                Err(join_err) => {
                    self.log_diagnostic(&format!("usage recording task failed for chat {chat_id}: {join_err}"));
                }
            }
        }

        match outcome {
            Ok(TurnExecutionOutput {
                model,
                attended_idle_warm,
                told_facts_in_req,
                workspace_root,
                last_ctx,
                last_opts,
                stable_head,
                last_prompt_tokens,
            }) => {
                let final_timeline = timeline.finish("completed", None);
                let mut msg = Object::new();
                msg.insert("id", Value::from(reply_id.as_str()));
                msg.insert("role", Value::from("assistant"));
                msg.insert("content", Value::from(content.as_str()));
                msg.insert("timeline", final_timeline.clone());
                if !ui_visuals.is_empty() {
                    let visuals_arr: Vec<Value> = ui_visuals
                        .iter()
                        .map(|(raw_id, visual)| {
                            let mut v = visual.clone();
                            if let Some(pub_id) = timeline.public_tool_call_id(raw_id) {
                                v.tool_call_id = Some(pub_id);
                            }
                            v.to_aiden_value()
                        })
                        .collect();
                    msg.insert("uiVisuals", Value::Array(visuals_arr));
                }
                let meta = AppendMeta {
                    provider_id: Some(model.provider.clone()),
                    model: Some(model.id.clone()),
                    auto_title: false,
                    ..AppendMeta::default()
                };
                match self.append_chat_message(&chat_id, &Value::Object(msg), meta) {
                    Ok(updated) => {
                        run.set_persistence(DaemonGenerationPersistence::FinalSaved);
                        send(
                            "chat:done",
                            json!({
                                "streamId": stream_id,
                                "content": content,
                                "chat": Value::Object(updated.clone()),
                                "timeline": final_timeline,
                            }),
                        );
                        // Arm real background idle warmer if opted in, attended, not long-retention, and economics pay off.
                        if attended_idle_warm
                            && let (Some(ctx), Some(opts), Some(prompt_tokens)) =
                                (last_ctx, last_opts, last_prompt_tokens)
                            && let Some(ttl_s) = model.prompt_cache.as_ref().and_then(|pc| pc.short)
                            && let Some(delay_ms) = get_cache_warming_delay_ms((ttl_s * 1000.0) as u64)
                            && cache_warming_pays(&model.cost, prompt_tokens, true)
                        {
                            let settled_updated_at = updated.get("updatedAt").and_then(Value::as_f64);
                            let settled_msg_count =
                                updated.get("messages").and_then(Value::as_array).map_or(0, Vec::len);
                            let settled_model = updated.get("model").and_then(Value::as_str).map(str::to_owned);
                            self.arm_idle_warmer(IdleWarmerParams {
                                chat_id: chat_id.clone(),
                                document_id: owner.document_id.clone(),
                                provider_id: model.provider.clone(),
                                model_id: model.id.clone(),
                                settled_updated_at,
                                settled_msg_count,
                                settled_model,
                                replay_context: ctx,
                                replay_options: opts,
                                stable_head,
                                told_facts_in_request: told_facts_in_req,
                                workspace_root,
                                delay_ms,
                            });
                        }
                    }
                    Err(save_err) => {
                        // Retry once as the partial answer with a failed timeline.
                        let failed_timeline = override_timeline_status(&final_timeline, "failed", None);
                        let mut partial = Object::new();
                        partial.insert("id", Value::from(reply_id.as_str()));
                        partial.insert("role", Value::from("assistant"));
                        partial.insert("content", Value::from(content.as_str()));
                        partial.insert("timeline", failed_timeline.clone());
                        let saved =
                            self.append_chat_message(&chat_id, &Value::Object(partial), AppendMeta::default()).is_ok();
                        run.set_persistence(if saved {
                            DaemonGenerationPersistence::PartialSaved
                        } else {
                            DaemonGenerationPersistence::PartialLost
                        });
                        send(
                            "chat:error",
                            json!({
                                "streamId": stream_id,
                                "message": save_err,
                                "cancelled": false,
                                "timeline": failed_timeline,
                            }),
                        );
                    }
                }
            }
            Err(err_msg) => {
                let cancelled = run.stop_requested();
                let origin = run.cancellation_origin();
                let finished = if cancelled {
                    timeline.finish("cancelled", origin.as_deref())
                } else {
                    timeline.finish("failed", None)
                };
                if run.persistence() == DaemonGenerationPersistence::None
                    && (!content.is_empty() || !produced.is_empty())
                {
                    let mut partial = Object::new();
                    partial.insert("id", Value::from(reply_id.as_str()));
                    partial.insert("role", Value::from("assistant"));
                    partial.insert("content", Value::from(content.as_str()));
                    partial.insert("timeline", finished.clone());
                    let saved =
                        self.append_chat_message(&chat_id, &Value::Object(partial), AppendMeta::default()).is_ok();
                    run.set_persistence(if saved {
                        DaemonGenerationPersistence::PartialSaved
                    } else {
                        DaemonGenerationPersistence::PartialLost
                    });
                }
                send(
                    "chat:error",
                    json!({
                        "streamId": stream_id,
                        "message": err_msg,
                        "cancelled": cancelled,
                        "timeline": finished,
                    }),
                );
            }
        }
    }

    async fn execute_turn_body<F: Fn(&str, Value)>(
        self: &Arc<Self>,
        state: TurnExecutionState<'_, F>,
    ) -> Result<TurnExecutionOutput, String> {
        let TurnExecutionState {
            stream_id,
            params,
            owner,
            run,
            watchdog,
            timeline,
            content,
            produced,
            ui_visuals,
            send,
        } = state;
        if run.stop_requested() || owner.is_destroyed() {
            return Err("Generation cancelled.".to_owned());
        }
        let chat = self
            .chat_store
            .get(&params.chat_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "The chat is unavailable.".to_owned())?;
        let is_bot_chat = chat.get("botId").and_then(Value::as_str).is_some();
        let bot_runtime = if is_bot_chat {
            let bots = lock(&self.bots).clone();
            if bots.is_none() || params.bot_audience_id.is_none() {
                return Err("This chat requires a Bot capability audience.".to_owned());
            }
            bots
        } else {
            None
        };

        let workspace = if bot_runtime.is_some() {
            CliWorkspace {
                id: params.workspace_id.clone(),
                folder_path: self.agent_dir.to_string_lossy().into_owned(),
                canonical_path: self.agent_dir.to_string_lossy().into_owned(),
                access: WorkspaceAccess::Full,
                memory_enabled: Some(false),
            }
        } else {
            load_cli_workspaces(&self.agent_dir)?
                .into_iter()
                .find(|w| w.id == params.workspace_id)
                .ok_or_else(|| "The workspace is unavailable.".to_owned())?
        };

        let unattended = bot_runtime.is_none() && matches!(params.usage_source.as_str(), "telegram" | "scheduled");
        let declared_access = if bot_runtime.is_some() { WorkspaceAccess::Full } else { workspace.access };
        let pinned_workspace = if bot_runtime.is_none() && declared_access != WorkspaceAccess::None {
            Some(capture_canonical_directory_identity(Path::new(&workspace.folder_path), true)?)
        } else {
            None
        };
        let initial_access = if bot_runtime.is_some() {
            WorkspaceAccess::Full
        } else {
            access_for_workspace(&self.agent_dir, &workspace.id)
        };
        let has_workspace_access = bot_runtime.is_some() || initial_access != WorkspaceAccess::None;
        let workspace_root_opt = has_workspace_access.then(|| PathBuf::from(&workspace.folder_path));

        // Bot / workspace authority revalidation closure
        let assert_authority = || -> BoxFut<'_, Result<(), String>> {
            let bot_rt = bot_runtime.clone();
            let pinned = pinned_workspace.clone();
            let ws_id = workspace.id.clone();
            let ws_folder = workspace.folder_path.clone();
            let agent_dir = self.agent_dir.clone();
            let run_c = Arc::clone(run);
            let owner_c = owner.clone();
            Box::pin(async move {
                if run_c.stop_requested() || owner_c.is_destroyed() {
                    return Err("Generation authority was revoked.".to_owned());
                }
                if let Some(bot) = bot_rt {
                    (bot.revalidate_before_effect)().await?;
                    if run_c.stop_requested() || owner_c.is_destroyed() {
                        return Err("Generation authority was revoked.".to_owned());
                    }
                    return Ok(());
                }
                if !has_workspace_access {
                    return Ok(());
                }
                if let Some(p) = &pinned {
                    assert_canonical_directory_identity(p)?;
                }
                let tier = access_for_workspace(&agent_dir, &ws_id);
                if tier == WorkspaceAccess::None
                    || access_for(&agent_dir, Path::new(&ws_folder)) == WorkspaceAccess::None
                {
                    return Err("Workspace instruction access changed. Start a new response.".to_owned());
                }
                if run_c.stop_requested() || owner_c.is_destroyed() {
                    return Err("Generation authority was revoked.".to_owned());
                }
                Ok(())
            })
        };

        assert_authority().await?;

        // Build AGENTS.md instructions: global AGENTS.md always included; workspace AGENTS.md included
        // only when has_workspace_access, and fails closed if symlinked or hard-linked.
        let mut system_sections: Vec<String> = vec!["You are Aiden, a helpful assistant.".to_owned()];
        if let Ok(global_root) = capture_canonical_directory_identity(&self.agent_dir, false)
            && let Some(global_agents) = read_cli_agents_instructions(&global_root)?
            && !global_agents.trim().is_empty()
        {
            system_sections.push(global_agents);
        }
        if bot_runtime.is_none()
            && has_workspace_access
            && let Some(pinned) = &pinned_workspace
            && let Some(ws_agents) = read_cli_agents_instructions(pinned)?
            && !ws_agents.trim().is_empty()
        {
            system_sections.push(ws_agents);
        }
        if let Some(bot) = &bot_runtime {
            assert_authority().await?;
            if !bot.instructions.trim().is_empty() {
                system_sections.push(bot.instructions.clone());
            }
        }

        // Memory always-on facts (kept as tail after stable head for Anthropic cache breakpoints).
        let base_system = system_sections.join("\n\n");
        let approved_facts = if bot_runtime.is_none() && has_workspace_access {
            self.approved_memory_facts(workspace_root_opt.as_deref())
        } else {
            Vec::new()
        };
        let (system_prompt, stable_head) = if !approved_facts.is_empty() {
            {
                let mut told_map = lock(&self.memory_facts_told);
                let set = told_map.entry(params.chat_id.clone()).or_default();
                for f in &approved_facts {
                    set.insert(f.clone());
                }
            }
            let tail = format!("## Memory\n{}", approved_facts.join("\n"));
            (format!("{base_system}\n\n{tail}"), Some(base_system))
        } else {
            (base_system, None)
        };

        let runtime = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone())?;
        let (mut model, _) = runtime
            .get_model(&params.provider_id, &params.model)
            .ok_or_else(|| "The saved provider/model is unavailable.".to_owned())?;
        let api_key = runtime.resolve_api_key(&params.provider_id)?;
        without_message_threads(&mut model);

        let attended = bot_runtime.is_none() && !unattended;
        let long_retention = attended
            && profile_keeps_long_prompt_cache(&self.agent_dir)
            && model.api == API_ANTHROPIC_MESSAGES
            && model.name.to_ascii_lowercase().contains("claude");
        let cache_retention = if long_retention { CacheRetention::Long } else { CacheRetention::Short };

        let session_settings = daemon_settings_manager(
            Path::new(&workspace.folder_path),
            &self.agent_dir,
            DaemonSessionWarming { attended, long_retention },
            &self.env,
        );

        // Start enabled MCP servers BEFORE opening the session journal, guarded by an RAII
        // disconnect guard so any failure before or during session open still stops started MCP
        // child processes cleanly.
        let mut eager_mcp_tools: Vec<Arc<dyn AgentTool>> = Vec::new();
        let _mcp_guard = if bot_runtime.is_none() && has_workspace_access {
            if let Some(mcp_mgr) = load_cli_mcp_manager(&self.agent_dir, &self.env) {
                let guard = McpDisconnectGuard(Some(Arc::clone(&mcp_mgr)));
                let mgr_for_discover = Arc::clone(&mcp_mgr);
                if let Ok(discovered) =
                    tokio::task::spawn_blocking(move || mgr_for_discover.turn_tools(None, None, false).tools).await
                {
                    eager_mcp_tools = discovered;
                }
                guard
            } else {
                McpDisconnectGuard(None)
            }
        } else {
            McpDisconnectGuard(None)
        };

        // Open real Pi v4 JSONL session journal (surfaces open/parse/write errors).
        let session = self.open_or_create_session(&params.chat_id, &workspace.folder_path)?;
        let prior_branch = session.branch().await.map_err(|e| e.0)?;
        let prev_prompt_tokens = prior_branch.iter().rev().find_map(|entry| match &entry.kind {
            EntryKind::Message { message: AgentMessage::Assistant(a) } if a.usage.input > 0.0 => {
                Some(a.usage.input as u64)
            }
            _ => None,
        });

        // Build real workspace coding tools, todo tool, web_search, and lazy MCP tools.
        let mut declared_tools: Vec<Tool> = Vec::new();
        let mut coding_tools: Vec<ToolSpec> = Vec::new();
        let mut extra_agent_tools: Vec<Arc<dyn AgentTool>> = Vec::new();

        if let Some(bot) = &bot_runtime {
            for t in &bot.tools {
                declared_tools.push(Tool {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    parameters: t.parameters.clone(),
                    constrained_sampling: None,
                });
            }
        } else if has_workspace_access {
            // Real workspace file/shell tools confined to the pinned workspace folder.
            coding_tools = cli_workspace_coding_tools(
                Path::new(&workspace.folder_path),
                pinned_workspace.as_ref(),
                false,
                &self.env,
            )?;
            for spec in &coding_tools {
                declared_tools.push(tool_spec_to_declaration(spec));
            }
            // Real `todo` tool backed by the session branch.
            let branch_values: Vec<Value> = prior_branch.iter().filter_map(|e| aiden_json::to_value(e).ok()).collect();
            let initial_todo = replay_todo_state_entries(&branch_values).unwrap_or_default();
            if let Ok(todo_rt) = create_todo_extension_runtime(initial_todo, None) {
                for tool in todo_rt.extension.tools() {
                    declared_tools.push(tool_declaration(tool.as_ref()));
                    extra_agent_tools.push(tool);
                }
            }
            // Real `web_search` tool when configured in `<agentDir>/web-search.json`.
            let env_pairs = raw_env_pairs(&self.env);
            if let Some(search) = serve_web_search_tool(&self.agent_dir.join("web-search.json"), &env_pairs) {
                let tool: Arc<dyn AgentTool> = Arc::new(SpecTool(search));
                declared_tools.push(tool_declaration(tool.as_ref()));
                extra_agent_tools.push(tool);
            }
            // Eagerly discovered MCP tools (guard cleans them up when turn ends or fails).
            for tool in eager_mcp_tools {
                declared_tools.push(tool_declaration(tool.as_ref()));
                extra_agent_tools.push(tool);
            }
            // Built-in daemon extension tools (memory, native visuals, advisor).
            declared_tools.push(Tool {
                name: "remember_fact".to_owned(),
                description: "Remember a fact in workspace memory.".to_owned(),
                parameters: json!({"type": "object", "properties": {"fact": {"type": "string"}, "alwaysOn": {"type": "boolean"}}}),
                constrained_sampling: None,
            });
            declared_tools.push(Tool {
                name: "forget_fact".to_owned(),
                description: "Forget a remembered fact by id.".to_owned(),
                parameters: json!({"type": "object", "properties": {"factId": {"type": "string"}}}),
                constrained_sampling: None,
            });
            declared_tools.push(Tool {
                name: "render_ui".to_owned(),
                description: "Render a native visual.".to_owned(),
                parameters: json!({"type": "object", "properties": {"title": {"type": "string"}, "markup": {"type": "string"}}}),
                constrained_sampling: None,
            });
            declared_tools.push(Tool {
                name: "advisor".to_owned(),
                description: "Request one tool-free second opinion from another model.".to_owned(),
                parameters: json!({"type": "object", "properties": {"providerId": {"type": "string"}, "modelId": {"type": "string"}}}),
                constrained_sampling: None,
            });
        }

        // Build surface hooks if HookService is active
        let surface_hooks = lock(&self.hook_service).clone().map(|svc| {
            let target = WorkspaceChatHookTarget {
                chat_id: params.chat_id.clone(),
                workspace_root: workspace_root_opt.as_ref().map(|p| p.to_string_lossy().into_owned()),
            };
            let scopes = workspace_chat_hook_scopes(&target);
            let disp = svc.dispatcher().clone();
            SurfaceHooks::new(
                SurfaceHookTarget { scopes, cwd: workspace.folder_path.clone(), session_id: params.chat_id.clone() },
                Arc::new(move || Arc::new(disp.clone())),
                None,
            )
        });

        // Reconstruct prior conversation from real Pi v4 journal via `build_context()` + `convert_to_llm`
        // (automatically projects compaction summaries, tool calls, tool results, and hook contexts!).
        let mut messages: Vec<Message> = vec![Message::System(SystemMessage {
            content: MessageContent::Text(system_prompt.clone()),
            sections: None,
            tools_added: if declared_tools.is_empty() { None } else { Some(declared_tools.clone()) },
            tools_removed: None,
            timestamp: 0.0,
        })];
        let prior_ctx = session.build_context().await.map_err(|e| e.0)?;
        messages.extend(convert_to_llm(&prior_ctx.messages));

        let now_ms = SystemClock::new().now_ms() as f64;

        // Ensure a stored user message exists in ChatStore so UserPromptSubmit block marks can be
        // attached on block and cleared on retry, and collect any hydrated image attachments.
        let (stored_user_msg_id, had_hook_blocked, current_stored_msg) = {
            let existing = chat
                .get("messages")
                .and_then(Value::as_array)
                .and_then(|arr| arr.last())
                .and_then(Value::as_object)
                .filter(|m| {
                    m.get("role").and_then(Value::as_str) == Some("user")
                        && m.get("content").and_then(Value::as_str) == Some(params.text.as_str())
                })
                .and_then(|m| {
                    let id = m.get("id").and_then(Value::as_str)?.to_owned();
                    let blocked = m.get("hookBlocked").is_some_and(|v| !v.is_null());
                    Some((id, blocked, Some(m.clone())))
                });
            if let Some(found) = existing {
                found
            } else {
                let id = format!("msg_{}", uuid::Uuid::new_v4().simple());
                let mut umsg = Object::new();
                umsg.insert("id", Value::from(id.as_str()));
                umsg.insert("role", Value::from("user"));
                umsg.insert("content", Value::from(params.text.as_str()));
                umsg.insert("createdAt", Value::from(now_ms));
                drop(self.append_chat_message(&params.chat_id, &Value::Object(umsg), AppendMeta::default()));
                (id, false, None)
            }
        };

        let build_user_blocks = |text: &str, stored: Option<&Object>| -> Vec<Content> {
            let mut blocks = vec![Content::text(text.to_owned())];
            if let Some(attachments) = stored.and_then(|m| m.get("attachments")).and_then(Value::as_array) {
                for att in attachments {
                    let Some(obj) = att.as_object() else { continue };
                    if obj.get("kind").and_then(Value::as_str) != Some("image") {
                        continue;
                    }
                    let Some(data) = obj.get("data").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    let mime_type =
                        obj.get("mimeType").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("image/png");
                    blocks
                        .push(Content::Image(ImageContent { data: data.to_owned(), mime_type: mime_type.to_owned() }));
                }
            }
            blocks
        };

        // If the Pi v4 journal is empty (e.g. first turn of a forked chat whose visible history
        // was copied into ChatStore), seed prior messages (including image attachments, excluding
        // hookBlocked user prompts) into both the LLM context and the Pi v4 journal.
        if prior_ctx.messages.is_empty()
            && let Some(stored_msgs) = chat.get("messages").and_then(Value::as_array)
        {
            for item in stored_msgs {
                let Some(obj) = item.as_object() else { continue };
                if obj.get("id").and_then(Value::as_str) == Some(stored_user_msg_id.as_str()) {
                    continue;
                }
                if obj.get("hookBlocked").is_some_and(|v| !v.is_null()) {
                    continue;
                }
                let role = obj.get("role").and_then(Value::as_str).unwrap_or("");
                let text = obj.get("content").and_then(Value::as_str).unwrap_or("");
                let ts = obj.get("createdAt").and_then(Value::as_f64).unwrap_or(now_ms);
                match role {
                    "user" => {
                        let u = UserMessage {
                            content: MessageContent::Blocks(build_user_blocks(text, Some(obj))),
                            timestamp: ts,
                        };
                        messages.push(Message::User(u.clone()));
                        session.append_message(&AgentMessage::User(u)).await.map_err(|e| e.0)?;
                    }
                    "assistant" => {
                        let a = AssistantMessage {
                            content: vec![Content::text(text.to_owned())],
                            api: model.api.clone(),
                            provider: model.provider.clone(),
                            model: model.id.clone(),
                            response_model: None,
                            response_id: None,
                            provider_thinking_level: None,
                            thinking_level: None,
                            diagnostics: None,
                            usage: Usage::default(),
                            stop_reason: StopReason::Stop,
                            deferred: None,
                            error_message: None,
                            raw_stop_reason: None,
                            end_turn: None,
                            timestamp: ts,
                            duration_ms: None,
                        };
                        messages.push(Message::Assistant(a.clone()));
                        session.append_message(&AgentMessage::Assistant(a)).await.map_err(|e| e.0)?;
                    }
                    _ => {}
                }
            }
        }

        // UserPromptSubmit hook runs BEFORE persisting the prompt to the Pi v4 session journal or
        // sending it to the model so blocked prompts never enter the model's context.
        let mut user_prompt_hook_context: Option<String> = None;
        if bot_runtime.is_none()
            && let Some(hooks) = &surface_hooks
        {
            let mut payload = HookPayload::new(HookEvent::UserPromptSubmit, &params.chat_id, &workspace.folder_path);
            payload.prompt = Some(params.text.clone());
            if let Some(outcome) = hooks
                .dispatch(
                    HookEvent::UserPromptSubmit,
                    payload,
                    Some(format!("UserPromptSubmit:{}:{stream_id}", params.chat_id)),
                    Some(run.cancel.clone()),
                    None,
                )
                .await
            {
                let notices = hook_notice_lines(Some(&outcome));
                if !notices.is_empty() {
                    send(
                        "chat:status",
                        json!({ "streamId": stream_id, "phase": "hook_messages", "messages": notices }),
                    );
                }
                if outcome.block_prompt == Some(true) || outcome.stop_turn == Some(true) {
                    let reason = outcome
                        .reason
                        .clone()
                        .or_else(|| outcome.stop_reason.clone())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "Blocked by hook.".to_owned());
                    drop(self.chat_store.set_prompt_hook_block(&params.chat_id, &stored_user_msg_id, Some(&reason)));
                    return Err(reason);
                }
                user_prompt_hook_context = hook_turn_context_text(&[outcome.additional_context.as_deref()]);
            }
        }
        if had_hook_blocked {
            drop(self.chat_store.set_prompt_hook_block(&params.chat_id, &stored_user_msg_id, None));
        }

        let user_msg = UserMessage {
            content: MessageContent::Blocks(build_user_blocks(&params.text, current_stored_msg.as_ref())),
            timestamp: now_ms,
        };
        messages.push(Message::User(user_msg.clone()));
        session.append_message(&AgentMessage::User(user_msg)).await.map_err(|e| e.0)?;
        if let Some(ctx_text) = user_prompt_hook_context {
            let custom = hook_context_message(&ctx_text, now_ms);
            session.append_message(&custom).await.map_err(|e| e.0)?;
            messages.extend(convert_to_llm(&[custom]));
        }

        // Authority check right before provider request
        assert_authority().await?;

        let mut last_request_context: Option<Context>;
        let mut last_request_options: Option<SimpleStreamOptions>;
        let mut last_prompt_tokens: Option<u64> = None;
        let mut stop_continuations: u32 = 0;
        let mut separator = false;

        // Main model/tool loop
        loop {
            assert_authority().await?;

            let req_context = Context { system_prompt: None, messages: messages.clone(), tools: None };
            let req_options = SimpleStreamOptions {
                api_key: api_key.clone(),
                cache_retention: Some(cache_retention),
                session_id: Some(params.chat_id.clone()),
                ..SimpleStreamOptions::default()
            };

            // Arm real background streaming cache warmer if profile opts in and previous turn was large enough.
            if session_settings.get_cache_warming_mode() == CacheWarmingMode::Streaming
                && let Some(ttl_s) = model.prompt_cache.as_ref().and_then(|pc| pc.short)
                && let Some(delay_ms) = get_cache_warming_delay_ms((ttl_s * 1000.0) as u64)
            {
                let ref_tokens = last_prompt_tokens.or(prev_prompt_tokens);
                if ref_tokens.is_some_and(|t| cache_warming_pays(&model.cost, t, false)) {
                    self.arm_streaming_warmer(StreamingWarmerParams {
                        chat_id: params.chat_id.clone(),
                        provider_id: model.provider.clone(),
                        model_id: model.id.clone(),
                        replay_context: req_context.clone(),
                        replay_options: req_options.clone(),
                        delay_ms,
                        parent_cancel: run.cancel.clone(),
                    });
                }
            }

            let on_payload: Option<Box<PayloadFn>> = stable_head.clone().map(|head| {
                Box::new(move |payload: &Value, payload_model: &Model| {
                    with_prompt_cache_breakpoints_payload(
                        payload,
                        &payload_model.api,
                        Some(head.as_str()),
                        aiden_generation_core::prompt_cache::CacheModel {
                            id: Some(&payload_model.id),
                            name: Some(&payload_model.name),
                        },
                    )
                }) as Box<PayloadFn>
            });

            let abort = AbortHandle::new();
            run.set_abort_handle(Some(abort.clone()));
            let client = Client::new(Arc::new(SystemClock::new()));
            let mut stream =
                stream_simple_with_payload(&client, &model, &req_context, &req_options, abort, on_payload.as_deref())?;

            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AssistantMessageEvent>();
            tokio::task::spawn_blocking(move || {
                while let Some(ev) = stream.next_event() {
                    if tx.send(ev).is_err() {
                        break;
                    }
                }
            });

            let mut final_assistant: Option<AssistantMessage> = None;
            while let Some(ev) = rx.recv().await {
                match ev {
                    AssistantMessageEvent::TextDelta { delta, .. } => {
                        watchdog.activity();
                        timeline.thinking_ended();
                        let piece = if separator && !content.is_empty() { format!("\n{delta}") } else { delta };
                        separator = false;
                        content.push_str(&piece);
                        // JS/TS string length is UTF-16 code units, not UTF-8 bytes.
                        timeline.set_content_offset(utf16_len(content) as f64);
                        send("chat:delta", json!({ "streamId": stream_id, "delta": piece }));
                    }
                    AssistantMessageEvent::ThinkingDelta { delta, .. } => {
                        watchdog.activity();
                        timeline.thinking_started();
                        send("chat:reasoning-delta", json!({ "streamId": stream_id, "delta": delta }));
                    }
                    AssistantMessageEvent::ToolcallDelta { .. } => {
                        watchdog.activity();
                    }
                    AssistantMessageEvent::Done { message, .. } => {
                        watchdog.activity();
                        final_assistant = Some(message);
                    }
                    AssistantMessageEvent::Error { error, .. } => {
                        final_assistant = Some(error);
                    }
                    _ => {}
                }
            }
            run.set_abort_handle(None);
            self.cancel_streaming_warmer(&params.chat_id);

            if run.stop_requested() {
                if let Some(msg) = final_assistant {
                    produced.push(msg);
                }
                return Err("Generation cancelled.".to_owned());
            }

            let assistant_msg = final_assistant.ok_or_else(|| "Generation returned no final answer.".to_owned())?;
            produced.push(assistant_msg.clone());
            if assistant_msg.stop_reason == StopReason::Error || assistant_msg.stop_reason == StopReason::Aborted {
                return Err(assistant_msg.error_message.unwrap_or_else(|| "Generation failed.".to_owned()));
            }

            let prompt_tokens = assistant_msg.usage.input.max(0.0) as u64;
            if prompt_tokens > 0 {
                last_prompt_tokens = Some(prompt_tokens);
            }

            separator = true;
            messages.push(Message::Assistant(assistant_msg.clone()));
            // Persist full AssistantMessage (including ToolCall blocks & usage) to the Pi v4 journal.
            session.append_message(&AgentMessage::Assistant(assistant_msg.clone())).await.map_err(|e| e.0)?;
            last_request_context = Some(req_context.clone());
            last_request_options = Some(req_options.clone());

            // Collect tool calls from assistant message
            let tool_calls: Vec<ToolCall> = assistant_msg
                .content
                .iter()
                .filter_map(|c| match c {
                    Content::ToolCall(tc) => Some(tc.clone()),
                    _ => None,
                })
                .collect();

            if !tool_calls.is_empty() {
                // Record every tool call started in timeline up front so cancellation mid-batch marks
                // both the running call and any unstarted later call as cancelled + stoppedByUser.
                for tc in &tool_calls {
                    timeline.tool_started(&tc.id, &tc.name, Some(&Value::Object(tc.arguments.clone())));
                }
                let mut batch_aborted = false;
                let mut hook_stopped_turn = false;
                for tc in &tool_calls {
                    if run.stop_requested() || batch_aborted || hook_stopped_turn {
                        let by_user = run.cancellation_origin().as_deref() == Some("user_stop");
                        timeline.tool_finished(&tc.id, "cancelled", None, by_user);
                        continue;
                    }
                    watchdog.activity();
                    send("chat:tool", json!({ "streamId": stream_id, "toolName": tc.name, "phase": "call" }));
                    let args_val = Value::Object(tc.arguments.clone());
                    let tool_res = self
                        .execute_tool_call(ToolCallContext {
                            stream_id,
                            params,
                            owner,
                            run,
                            timeline,
                            workspace: &workspace,
                            pinned_workspace: pinned_workspace.as_ref(),
                            bot_runtime: bot_runtime.as_ref(),
                            surface_hooks: surface_hooks.as_ref(),
                            coding_tools: &coding_tools,
                            extra_agent_tools: &extra_agent_tools,
                            tc,
                            args_val: &args_val,
                            has_workspace_access,
                            unattended,
                            messages: &messages,
                            ui_visuals,
                            send,
                        })
                        .await;
                    watchdog.activity();
                    match tool_res {
                        Ok(ToolCallExecution { text: result_text, details, is_error, stop_turn }) => {
                            if run.stop_requested() {
                                batch_aborted = true;
                                let by_user = run.cancellation_origin().as_deref() == Some("user_stop");
                                timeline.tool_finished(&tc.id, "cancelled", None, by_user);
                            } else {
                                let status = if is_error { "failed" } else { "completed" };
                                timeline.tool_finished(&tc.id, status, None, false);
                                send(
                                    "chat:tool",
                                    json!({
                                        "streamId": stream_id,
                                        "toolName": tc.name,
                                        "phase": if is_error { "error" } else { "result" }
                                    }),
                                );
                                let tr = ToolResultMessage {
                                    tool_call_id: tc.id.clone(),
                                    tool_name: tc.name.clone(),
                                    content: vec![Content::text(result_text)],
                                    details,
                                    is_error,
                                    timestamp: SystemClock::new().now_ms() as f64,
                                };
                                // Persist tool result to the Pi v4 journal so later turns see it.
                                session
                                    .append_message(&AgentMessage::ToolResult(tr.clone().into()))
                                    .await
                                    .map_err(|e| e.0)?;
                                messages.push(Message::ToolResult(tr));
                                if stop_turn {
                                    hook_stopped_turn = true;
                                }
                            }
                        }
                        Err(abort_err) => {
                            let by_user = run.cancellation_origin().as_deref() == Some("user_stop");
                            timeline.tool_finished(&tc.id, "cancelled", None, by_user);
                            for later in tool_calls.iter().skip_while(|other| other.id != tc.id).skip(1) {
                                timeline.tool_finished(&later.id, "cancelled", None, by_user);
                            }
                            return Err(abort_err);
                        }
                    }
                }
                if batch_aborted || run.stop_requested() {
                    return Err("Generation cancelled.".to_owned());
                }
                if hook_stopped_turn {
                    break;
                }
                continue;
            }

            // Record cached session prefix for cached-prefix compaction
            if bot_runtime.is_none() {
                let mut prefix_msgs: Vec<Message> =
                    req_context.messages.iter().filter(|m| !matches!(m, Message::System(_))).cloned().collect();
                prefix_msgs.push(Message::Assistant(assistant_msg.clone()));
                lock(&self.session_prefixes).insert(
                    params.chat_id.clone(),
                    CachedSessionPrefix {
                        provider: model.provider.clone(),
                        model_id: model.id.clone(),
                        system_prompt: system_prompt.clone(),
                        tools: declared_tools.clone(),
                        messages: prefix_msgs,
                        stable_head: stable_head.clone(),
                    },
                );
            }

            // Stop hooks may keep a workspace chat going up to MAX_STOP_HOOK_CONTINUATIONS times.
            if bot_runtime.is_none()
                && stop_continuations < MAX_STOP_HOOK_CONTINUATIONS
                && let Some(hooks) = &surface_hooks
            {
                let mut payload = HookPayload::new(HookEvent::Stop, &params.chat_id, &workspace.folder_path);
                payload.stop_hook_active = Some(stop_continuations > 0);
                let stop_outcome = hooks
                    .dispatch(
                        HookEvent::Stop,
                        payload,
                        Some(format!("Stop:{}:{stream_id}:{stop_continuations}", params.chat_id)),
                        Some(run.cancel.clone()),
                        None,
                    )
                    .await;
                if run.stop_requested() {
                    return Err("Generation cancelled.".to_owned());
                }
                if let Some(next_prompt) = hook_stop_continuation(stop_outcome.as_ref()) {
                    stop_continuations += 1;
                    assert_authority().await?;
                    let cont = UserMessage {
                        content: MessageContent::Text(next_prompt.clone()),
                        timestamp: SystemClock::new().now_ms() as f64,
                    };
                    session.append_message(&AgentMessage::User(cont.clone())).await.map_err(|e| e.0)?;
                    messages.push(Message::User(cont));
                    continue;
                }
            }

            // Auto-compaction when prompt tokens exceed the threshold (contextWindow - reserve)
            // and there is enough conversation history beyond `keepRecentTokens` to summarize.
            let threshold = (model.context_window.max(0.0) as u64).saturating_sub(16_384).max(16_000);
            let history_chars: usize = messages
                .iter()
                .filter(|m| !matches!(m, Message::System(_)))
                .map(|m| match m {
                    Message::User(u) => message_content_text(&u.content).len(),
                    Message::Assistant(a) => assistant_text(a).len(),
                    Message::ToolResult(t) => t
                        .content
                        .iter()
                        .filter_map(|c| match c {
                            Content::Text(txt) => Some(txt.text.len()),
                            _ => None,
                        })
                        .sum(),
                    Message::System(_) => 0,
                })
                .sum();
            let est_history_tokens = ((history_chars / 4) as u64).max(1);
            if bot_runtime.is_none()
                && prompt_tokens >= threshold
                && messages.len() >= 4
                && est_history_tokens >= session_settings.keep_recent_tokens()
            {
                let told_set = lock(&self.memory_facts_told).get(&params.chat_id).cloned().unwrap_or_default();
                let current_approved = self.approved_memory_facts(workspace_root_opt.as_deref());
                let cached = lock(&self.session_prefixes).get(&params.chat_id).cloned();
                let branch_entries = session.branch().await.map_err(|e| e.0)?;
                let compaction_settings = CompactionSettings {
                    enabled: true,
                    reserve_tokens: 16_384.0,
                    keep_recent_tokens: session_settings.keep_recent_tokens() as f64,
                };
                if let Some(preparation) = prepare_compaction(&branch_entries, compaction_settings)
                    && (!preparation.messages_to_summarize.is_empty() || !preparation.turn_prefix_messages.is_empty())
                {
                    let check_pinned = pinned_workspace.clone();
                    let ws_id = workspace.id.clone();
                    let ws_folder = workspace.folder_path.clone();
                    let agent_dir = self.agent_dir.clone();
                    let run_for_compact = Arc::clone(run);
                    let check_fn: CliAuthorityCheck = Arc::new(move || {
                        if run_for_compact.stop_requested() {
                            return Err("Compaction cancelled.".to_owned());
                        }
                        if let Some(p) = &check_pinned {
                            assert_canonical_directory_identity(p)?;
                        }
                        if has_workspace_access
                            && (access_for_workspace(&agent_dir, &ws_id) == WorkspaceAccess::None
                                || access_for(&agent_dir, Path::new(&ws_folder)) == WorkspaceAccess::None)
                        {
                            return Err("Workspace instruction access changed.".to_owned());
                        }
                        Ok(())
                    });
                    let runtime_c = runtime.clone();
                    runtime_c.bind_authority(Arc::clone(&check_fn));
                    let model_c = model.clone();
                    let api_key_c = api_key.clone();
                    let mut summarize_agent_msgs = preparation.messages_to_summarize.clone();
                    summarize_agent_msgs.extend(preparation.turn_prefix_messages.clone());
                    let msgs_c = convert_to_llm(&summarize_agent_msgs);
                    // Tie compaction's AbortHandle directly to `run` so stop/shutdown aborts it immediately!
                    let compact_abort = AbortHandle::new();
                    run.set_abort_handle(Some(compact_abort.clone()));
                    let compact_outcome = tokio::task::spawn_blocking(move || {
                        compact_without_memory_facts(CompactionInput {
                            runtime: &runtime_c,
                            model: &model_c,
                            api_key: api_key_c.as_deref(),
                            messages_to_summarize: &msgs_c,
                            told_facts: &told_set,
                            approved_facts: &current_approved,
                            cached_prefix: cached.as_ref(),
                            branch_entries: &branch_entries,
                            assert_authority: Some(&check_fn),
                            abort: compact_abort,
                        })
                    })
                    .await;
                    run.set_abort_handle(None);

                    if run.stop_requested() {
                        return Err("Generation cancelled.".to_owned());
                    }
                    match compact_outcome {
                        Ok(Ok(Some(summary))) => {
                            let compact_id = format!("compact_{}", uuid::Uuid::new_v4().simple());
                            let (read_files, modified_files) = compute_file_lists(&preparation.file_ops);
                            let details = if read_files.is_empty() && modified_files.is_empty() {
                                None
                            } else {
                                Some(json!({ "readFiles": read_files, "modifiedFiles": modified_files }))
                            };
                            session
                                .append_compaction(CompactionAppend {
                                    id: compact_id,
                                    summary,
                                    retained_tail: preparation.retained_tail,
                                    tokens_before: prompt_tokens as f64,
                                    details,
                                    usage: None,
                                })
                                .await
                                .map_err(|e| e.0)?;
                            lock(&self.session_prefixes).remove(&params.chat_id);
                        }
                        Ok(Ok(None)) => {
                            // Summary restated a removed/told memory fact and was discarded by policy.
                        }
                        Ok(Err(err)) => {
                            self.log_diagnostic(&format!("auto-compaction failed for {}: {err}", params.chat_id));
                            send(
                                "chat:status",
                                json!({ "streamId": stream_id, "phase": "compaction_failed", "message": err }),
                            );
                        }
                        Err(join_err) => {
                            let msg = format!("Compaction task failed: {join_err}");
                            self.log_diagnostic(&msg);
                            send(
                                "chat:status",
                                json!({ "streamId": stream_id, "phase": "compaction_failed", "message": msg }),
                            );
                        }
                    }
                }
            }

            break;
        }

        if content.is_empty() {
            let joined: Vec<String> = produced.iter().map(assistant_text).filter(|s| !s.is_empty()).collect();
            *content = joined.join("\n");
        }
        let attended_idle_warm = attended
            && owner.kind == "remote"
            && cache_retention != CacheRetention::Long
            && profile_warms_caches(&self.agent_dir);

        Ok(TurnExecutionOutput {
            model,
            attended_idle_warm,
            told_facts_in_req: approved_facts,
            workspace_root: workspace_root_opt,
            last_ctx: last_request_context,
            last_opts: last_request_options,
            stable_head,
            last_prompt_tokens,
        })
    }

    async fn execute_tool_call<F: Fn(&str, Value)>(
        self: &Arc<Self>,
        ctx: ToolCallContext<'_, F>,
    ) -> Result<ToolCallExecution, String> {
        let ToolCallContext {
            stream_id,
            params,
            owner,
            run,
            timeline,
            workspace,
            pinned_workspace,
            bot_runtime,
            surface_hooks,
            coding_tools,
            extra_agent_tools,
            tc,
            args_val,
            has_workspace_access,
            unattended,
            messages,
            ui_visuals,
            send,
        } = ctx;
        // Revalidate authority before every tool call
        if run.stop_requested() || owner.is_destroyed() {
            return Err("Generation cancelled.".to_owned());
        }
        if let Some(bot) = bot_runtime {
            (bot.revalidate_before_effect)().await?;
            if run.stop_requested() || owner.is_destroyed() {
                return Err("Generation cancelled.".to_owned());
            }
            let Some(tool) = bot.tools.iter().find(|t| t.name == tc.name) else {
                return Ok(ToolCallExecution::err("This tool is outside the Bot capability grant.".to_owned()));
            };
            let res = (tool.execute)(tc.id.clone(), args_val.clone(), run.cancel.clone()).await;
            return match res {
                Ok(text) => Ok(ToolCallExecution::ok(text)),
                Err(e) => {
                    if run.stop_requested() {
                        Err("Generation cancelled.".to_owned())
                    } else {
                        Ok(ToolCallExecution::err(e))
                    }
                }
            };
        }

        // Workspace access check
        if !has_workspace_access {
            return Ok(ToolCallExecution::err("Workspace tools are disabled.".to_owned()));
        }
        if let Some(pinned) = pinned_workspace {
            assert_canonical_directory_identity(pinned)?;
        }
        let tier = access_for_workspace(&self.agent_dir, &workspace.id);
        if tier == WorkspaceAccess::None
            || access_for(&self.agent_dir, Path::new(&workspace.folder_path)) == WorkspaceAccess::None
        {
            return Err("Workspace instruction access changed. Start a new response.".to_owned());
        }

        // Built-in daemon extension tools (`remember_fact`, `forget_fact`, `render_ui`, `advisor`)
        // run directly when workspace access is active; workspace file/shell/MCP/todo tools pass
        // through PreToolUse hooks, approval policy, and PostToolUse hooks below.
        if tc.name == "remember_fact" {
            let fact = tc.arguments.get("fact").and_then(Value::as_str).unwrap_or("").trim();
            let always_on = tc.arguments.get("alwaysOn").and_then(Value::as_bool).unwrap_or(false);
            let scope = WriterMemoryScope::workspace(workspace_scope_id(Path::new(&workspace.folder_path)));
            let store = self.memory_store();
            let saved = store
                .put(MemoryFactInput {
                    id: None,
                    scope,
                    text: fact.to_owned(),
                    always_on,
                    provenance: MemoryProvenance::ChatMessage {
                        chat_id: params.chat_id.clone(),
                        message_id: tc.id.clone(),
                    },
                    confidence: None,
                    expires_at: None,
                    supersedes_id: None,
                })
                .map_err(|e| e.to_string())?;
            return Ok(ToolCallExecution::ok(format!("Saved fact [memory:{}]: {}", saved.id, saved.text)));
        }
        if tc.name == "forget_fact" {
            let fact_id = tc.arguments.get("factId").and_then(Value::as_str).unwrap_or("");
            let scope = WriterMemoryScope::workspace(workspace_scope_id(Path::new(&workspace.folder_path)));
            let store = self.memory_store();
            store.remove(&scope, fact_id).ok();
            return Ok(ToolCallExecution::ok(format!("Forgotten [memory:{fact_id}].")));
        }
        if tc.name == "render_artifact" {
            let title = tc.arguments.get("title").and_then(Value::as_str).unwrap_or("Artifact");
            let html = tc.arguments.get("html").and_then(Value::as_str).unwrap_or("");
            let layout = tc.arguments.get("layout").and_then(Value::as_str).map(str::to_owned);
            let artifacts = ServerArtifactsTools::new(
                self.agent_dir.clone(),
                ServerArtifactsOptions {
                    library_dir: self.agent_dir.join("generative-ui"),
                    visuals: None,
                    find_browser: None,
                    render: None,
                    library_cache: None,
                },
            );
            let cancel_sig = aiden_genui_core::snapshot_core::CancelSignal::new();
            let cancel_sig_c = cancel_sig.clone();
            let run_tok = run.cancel.clone();
            let watch = tokio::spawn(async move {
                run_tok.cancelled().await;
                cancel_sig_c.abort();
            });
            let chat_id = params.chat_id.clone();
            let tc_id = tc.id.clone();
            let title_owned = title.to_owned();
            let html_owned = html.to_owned();
            let res = tokio::task::spawn_blocking(move || {
                artifacts.render_artifact(
                    &chat_id,
                    &tc_id,
                    &title_owned,
                    &html_owned,
                    layout.as_deref(),
                    Some(cancel_sig),
                )
            })
            .await
            .map_err(|e| e.to_string())?;
            watch.abort();
            return match res {
                Ok(out) => Ok(ToolCallExecution::ok(out.text)),
                Err(err) => Ok(ToolCallExecution::err(err)),
            };
        }
        if tc.name == "render_ui" {
            let title = tc.arguments.get("title").and_then(Value::as_str).unwrap_or("Visual");
            let markup = tc.arguments.get("markup").and_then(Value::as_str).unwrap_or("");
            let compiled = compile_aum(
                markup,
                CompileAumOptions {
                    fallback: FallbackTextOptions { chart_tables: true, plain_tables: true },
                    ..CompileAumOptions::default()
                },
            );
            let Some(tree) = compiled.tree else {
                return Ok(ToolCallExecution::err("Invalid visual markup.".to_owned()));
            };
            let shown = ui_visuals.len() < AIDEN_UI_LIMITS.per_response;
            if shown {
                let digest = Sha256::digest(format!("{}\0{}", params.chat_id, tc.id).as_bytes());
                let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
                let visual = ChatUiVisualV1 {
                    version: 1,
                    kind: "ui".to_owned(),
                    id: format!("ui-{}", &hex[..40]),
                    tool_call_id: Some(tc.id.clone()),
                    title: title.to_owned(),
                    catalog_version: AIDEN_UI_CATALOG_VERSION,
                    tree,
                    data_json: compiled.data_json,
                    state: compiled.state,
                    fallback_text: compiled.fallback_text.clone(),
                    layout: None,
                };
                ui_visuals.push((tc.id.clone(), visual));
            }
            return Ok(ToolCallExecution::ok(ui_visual_result_text(title, &compiled.fallback_text, shown)));
        }
        if tc.name == "advisor" {
            let target_provider = tc.arguments.get("providerId").and_then(Value::as_str).unwrap_or("");
            let target_model = tc.arguments.get("modelId").and_then(Value::as_str).unwrap_or("");
            let runtime = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone())?;
            let agent_dir = self.agent_dir.clone();
            let ws_id = workspace.id.clone();
            let ws_folder = workspace.folder_path.clone();
            let pinned = pinned_workspace.cloned();
            runtime.bind_authority(Arc::new(move || {
                if let Some(p) = &pinned {
                    assert_canonical_directory_identity(p)?;
                }
                if access_for_workspace(&agent_dir, &ws_id) == WorkspaceAccess::None
                    || access_for(&agent_dir, Path::new(&ws_folder)) == WorkspaceAccess::None
                {
                    return Err("Workspace instruction access changed. Start a new response.".to_owned());
                }
                Ok(())
            }));
            let msgs = messages.to_vec();
            let target_provider = target_provider.to_owned();
            let target_model = target_model.to_owned();
            let adv_abort = AbortHandle::new();
            run.set_abort_handle(Some(adv_abort.clone()));
            let res = tokio::task::spawn_blocking(move || {
                run_advisor_consultation(&runtime, &target_provider, &target_model, &msgs, None, adv_abort)
            })
            .await
            .map_err(|e| e.to_string())?;
            run.set_abort_handle(None);
            return match res {
                Ok(guidance) => Ok(ToolCallExecution::ok(guidance)),
                Err(err) => Err(err),
            };
        }

        // Aiden's own protected hook/agent config rules ALWAYS run BEFORE PreToolUse hooks!
        if matches!(tc.name.as_str(), "write_file" | "edit_file")
            && let Some(target_path) = tc.arguments.get("path").and_then(Value::as_str)
            && daemon_write_targets_protected_config(Path::new(&workspace.folder_path), target_path)
        {
            return Ok(ToolCallExecution::err("File tools cannot change hook or agent settings files.".to_owned()));
        }

        // PreToolUse hook dispatch
        let mut hook_asks = false;
        let mut hook_ask_reason = String::new();
        let mut pre_tool_additional_context: Option<String> = None;
        if let Some(hooks) = surface_hooks {
            let hook_tool = daemon_hook_tool_name(&tc.name);
            let args_serde = to_serde_json(args_val);
            let payload = hook_tool_payload(HookEvent::PreToolUse, hook_tool, &args_serde, Some(&tc.id));
            let idem = tool_call_idempotency_key(&format!("PreToolUse:{}", params.chat_id), &tc.id, Some(&args_serde));
            if let Some(outcome) =
                hooks.dispatch(HookEvent::PreToolUse, payload, Some(idem), Some(run.cancel.clone()), None).await
            {
                if run.stop_requested() {
                    return Err("Generation cancelled.".to_owned());
                }
                let notices = hook_notice_lines(Some(&outcome));
                if !notices.is_empty() {
                    send(
                        "chat:status",
                        json!({ "streamId": stream_id, "phase": "hook_messages", "messages": notices }),
                    );
                }
                if let Some(ctx) = outcome.additional_context.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    pre_tool_additional_context = Some(ctx.to_owned());
                }
                match outcome.decision {
                    Some(HookPermissionDecision::Deny) => {
                        return Ok(ToolCallExecution::err(hook_block_text(&outcome)));
                    }
                    Some(HookPermissionDecision::Ask) => {
                        if unattended {
                            return Ok(ToolCallExecution::err(format!(
                                "{} No one is here to approve it on this turn.",
                                hook_block_text(&outcome)
                            )));
                        }
                        hook_asks = true;
                        hook_ask_reason = hook_ask_text(&outcome);
                    }
                    _ => {}
                }
            }
        }

        if tier == WorkspaceAccess::Ask || hook_asks {
            let original = aiden_json::to_string(args_val);
            if original.len() > REMOTE_APPROVAL_INPUT_BUDGET_BYTES {
                return Ok(ToolCallExecution::err(
                    "The tool request exceeds the remote approval display budget.".to_owned(),
                ));
            }
            timeline.tool_awaiting_approval(&tc.id);
            let base_summary = match tc.name.as_str() {
                "write_file" | "edit_file" => summarize_tool_call(&tc.name, args_val),
                _ => daemon_approval_summary(&tc.name, args_val),
            };
            let summary = if hook_asks {
                let clipped: String = hook_ask_reason.chars().take(HOOK_ASK_SUMMARY_CHARS).collect();
                format!("{base_summary}\n\n{clipped}")
            } else {
                base_summary
            };
            let stream_id_c = stream_id.to_owned();
            let chat_id_c = params.chat_id.clone();
            let owner_c = owner.clone();
            let runs_c = Arc::clone(&self.runs);
            let journals_c = Arc::clone(&self.run_journals);
            let outcome = self
                .approvals
                .request(
                    DaemonApprovalDescriptor {
                        stream_id: stream_id.to_owned(),
                        tool_call_id: tc.id.clone(),
                        tool_name: tc.name.clone(),
                        summary,
                    },
                    run.cancel.clone(),
                    &owner.document_id,
                    move |prompt| {
                        let payload = json!({
                            "streamId": stream_id_c,
                            "approvalId": prompt.approval_id,
                            "toolCallId": prompt.tool_call_id,
                            "toolName": prompt.tool_name,
                            "summary": prompt.summary,
                        });
                        lock(&journals_c)
                            .entry(stream_id_c.clone())
                            .or_insert_with(|| RunJournalEntry {
                                chat_id: chat_id_c.clone(),
                                events: Vec::new(),
                                settled_at_ms: None,
                                settled_seq: 0,
                            })
                            .events
                            .push(json!({
                                "type": "approval",
                                "terminal": false,
                                "payload": payload,
                            }));
                        runs_c.publish(&stream_id_c, "chat:approval", &payload);
                        owner_c.send("chat:approval", payload);
                        Ok(())
                    },
                )
                .await;
            if run.stop_requested() || owner.is_destroyed() {
                return Err("Generation cancelled.".to_owned());
            }
            // Revalidate canonical workspace identity and access tier AFTER approval!
            if let Some(pinned) = pinned_workspace {
                assert_canonical_directory_identity(pinned)?;
            }
            if access_for_workspace(&self.agent_dir, &workspace.id) == WorkspaceAccess::None
                || access_for(&self.agent_dir, Path::new(&workspace.folder_path)) == WorkspaceAccess::None
            {
                return Err("Workspace instruction access changed. Start a new response.".to_owned());
            }
            if outcome != ApprovalOutcome::Allowed {
                return Ok(ToolCallExecution::err("The tool request was denied, changed or expired.".to_owned()));
            }
        }

        // Execute real workspace coding tool (`read_file`, `list_dir`, `glob`, `grep`, `edit_file`, `write_file`, `run_command`)
        let exec_outcome: Option<(String, Option<Value>, bool)> =
            if let Some(spec) = coding_tools.iter().find(|s| s.name == tc.name) {
                let spec_clone = spec.clone();
                let call = SpecToolCall::new(tc.id.clone(), args_val.clone());
                let (abort_sig, bridge_task) = bridge_cancel_to_abort(&run.cancel);
                let res = tokio::task::spawn_blocking(move || spec_clone.call(&call, Some(&abort_sig)))
                    .await
                    .map_err(|e| e.to_string())?;
                bridge_task.abort();
                match res {
                    Ok(tool_res) => Some((tool_res.first_text().unwrap_or("").to_owned(), None, false)),
                    Err(tool_err) => {
                        if tool_err.aborted || run.stop_requested() {
                            return Err("Generation cancelled.".to_owned());
                        }
                        Some((tool_err.message, None, true))
                    }
                }
            } else if let Some(agent_tool) = extra_agent_tools.iter().find(|t| t.name() == tc.name) {
                let cancel_sig = CancelSignal::new();
                let cancel_sig_c = cancel_sig.clone();
                let run_tok = run.cancel.clone();
                let watch = tokio::spawn(async move {
                    run_tok.cancelled().await;
                    cancel_sig_c.cancel();
                });
                let res = agent_tool.execute(&tc.id, tc.arguments.clone(), cancel_sig, ToolUpdates::new()).await;
                watch.abort();
                match res {
                    Ok(tool_res) => {
                        let is_err = tool_res.is_error.unwrap_or(false);
                        Some((tool_res.first_text().unwrap_or("").to_owned(), tool_res.details, is_err))
                    }
                    Err(tool_err) => {
                        if run.stop_requested() {
                            return Err("Generation cancelled.".to_owned());
                        }
                        Some((tool_err.0, None, true))
                    }
                }
            } else {
                None
            };

        let Some((mut out, details, is_error)) = exec_outcome else {
            return Ok(ToolCallExecution::err(format!("Unknown tool: {}", tc.name)));
        };

        if let Some(ctx) = pre_tool_additional_context {
            out = format!("{out}\n\n{ctx}");
        }

        // PostToolUse hook for any executed workspace/MCP/todo tool
        let mut stop_turn = false;
        if let Some(hooks) = surface_hooks {
            let hook_tool = daemon_hook_tool_name(&tc.name);
            if hooks.has(HookEvent::PostToolUse, Some(hook_tool)) {
                let args_serde = to_serde_json(args_val);
                let mut payload = hook_tool_payload(HookEvent::PostToolUse, hook_tool, &args_serde, Some(&tc.id));
                payload.tool_response = Some(serde_json::json!({ "content": out, "is_error": is_error }));
                let post = hooks
                    .dispatch(
                        HookEvent::PostToolUse,
                        payload,
                        Some(format!("PostToolUse:{}:{}", params.chat_id, tc.id)),
                        Some(run.cancel.clone()),
                        None,
                    )
                    .await;
                let mut notices = hook_notice_lines(post.as_ref());
                if post.as_ref().and_then(|o| o.stop_turn) == Some(true) {
                    stop_turn = true;
                    let reason =
                        post.as_ref().and_then(|o| o.stop_reason.as_deref()).map(str::trim).filter(|s| !s.is_empty());
                    let stop_line = match reason {
                        Some(r) => format!("Stopped by hook: {r}"),
                        None => "Stopped by hook.".to_owned(),
                    };
                    if !notices.iter().any(|l| l.starts_with("Stopped by hook")) {
                        notices.push(stop_line);
                    }
                }
                if !notices.is_empty() {
                    send(
                        "chat:status",
                        json!({ "streamId": stream_id, "phase": "hook_messages", "messages": notices }),
                    );
                }
                if let Some(add) = hook_post_tool_additions(post.as_ref()) {
                    out = format!("{out}\n\n{add}");
                }
            }
        }
        Ok(ToolCallExecution { text: out, details, is_error, stop_turn })
    }
}

fn chat_id_of(run: &Arc<DaemonGenerationRun>, daemon: &Arc<DaemonChats>, stream_id: &str) -> String {
    daemon
        .turns
        .find_run(|r| r.instance_id() == run.instance_id())
        .map(|(cid, _)| cid)
        .or_else(|| daemon.runs.summary(stream_id).map(|s: HostRunSummary| s.chat_id))
        .unwrap_or_default()
}

fn override_timeline_status(timeline: &Value, status: &str, origin: Option<&str>) -> Value {
    let mut obj = timeline.as_object().cloned().unwrap_or_default();
    obj.insert("status", Value::from(status));
    if let Some(orig) = origin {
        obj.insert("cancellationOrigin", Value::from(orig));
    }
    Value::Object(obj)
}

// ===========================================================================
// 11. Scheduled inference, Subagent worker & Remote projection
// ===========================================================================

/// Scheduled task descriptor (`runScheduledInference`).
#[derive(Debug, Clone, Default)]
pub struct ScheduledInferenceTask {
    /// Task id.
    pub id: String,
    /// Prompt text.
    pub prompt: String,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
    /// Workspace permission (`"full"`, `"ask"`, `"read"`, or `"none"`). Non-`"full"` gets read-only coding tools; `"none"` gets none.
    pub permission: Option<String>,
    /// Whether `web_search` is enabled for this scheduled task.
    pub web_search_enabled: bool,
    /// Approved MCP server ids for this scheduled task.
    pub mcp_server_ids: Vec<String>,
}

const SCHEDULED_MAX_TURNS: usize = 24;
const SCHEDULED_MAX_TOOL_CALLS: usize = 64;
const SCHEDULED_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Runs one scheduled inference turn with real workspace coding/MCP/web_search tools, pinned
/// workspace containment, single-link regular-file `AGENTS.md` checks, generation watchdog, and
/// usage recording (`packages/cli/src/scheduled-inference.ts`).
pub async fn run_scheduled_inference(
    agent_dir: &Path,
    workspace_dir: &Path,
    task: &ScheduledInferenceTask,
) -> Result<String, String> {
    run_scheduled_inference_with_env(
        agent_dir,
        workspace_dir,
        task,
        &EnvSnapshot::capture_all(),
        CancellationToken::new(),
    )
    .await
}

/// Runs one scheduled inference turn with an explicit [`EnvSnapshot`] and [`CancellationToken`]
/// (production entrypoint for `serve_startup`'s scheduler).
/// Optional runtime controls for [`run_scheduled_inference_with_options`].
#[derive(Clone, Default)]
pub struct ScheduledInferenceOptions {
    /// Overrides the default 6-hour wall-clock deadline (used by tests).
    pub wall_deadline: Option<Duration>,
    /// Shared daemon [`McpManager`] pool reused across scheduled runs instead of spawning fresh
    /// stdio children per run.
    pub shared_mcp: Option<Arc<McpManager>>,
}

/// Runs one scheduled inference turn with an explicit [`EnvSnapshot`] and [`CancellationToken`].
pub async fn run_scheduled_inference_with_env(
    agent_dir: &Path,
    workspace_dir: &Path,
    task: &ScheduledInferenceTask,
    env: &EnvSnapshot,
    external_cancel: CancellationToken,
) -> Result<String, String> {
    run_scheduled_inference_with_options(
        agent_dir,
        Some(workspace_dir),
        task,
        env,
        external_cancel,
        ScheduledInferenceOptions::default(),
        || Ok(()),
    )
    .await
}

/// Runs one scheduled inference turn with an explicit [`EnvSnapshot`], [`CancellationToken`], and
/// pre-network / pre-tool authority revalidation hook.
pub async fn run_scheduled_inference_with_authority<F>(
    agent_dir: &Path,
    workspace_dir: &Path,
    task: &ScheduledInferenceTask,
    env: &EnvSnapshot,
    external_cancel: CancellationToken,
    assert_authority: F,
) -> Result<String, String>
where
    F: Fn() -> Result<(), String> + Send + Sync,
{
    run_scheduled_inference_with_options(
        agent_dir,
        Some(workspace_dir),
        task,
        env,
        external_cancel,
        ScheduledInferenceOptions::default(),
        assert_authority,
    )
    .await
}

/// Runs one scheduled inference turn with optional workspace directory (omitted for MCP-only
/// scheduled tasks), shared [`McpManager`] pool, optional wall deadline override, and pre-network
/// / pre-tool authority revalidation hook.
pub async fn run_scheduled_inference_with_options<F>(
    agent_dir: &Path,
    workspace_dir: Option<&Path>,
    task: &ScheduledInferenceTask,
    env: &EnvSnapshot,
    external_cancel: CancellationToken,
    options: ScheduledInferenceOptions,
    assert_authority: F,
) -> Result<String, String>
where
    F: Fn() -> Result<(), String> + Send + Sync,
{
    assert_authority()?;
    let permission = task.permission.as_deref().unwrap_or("read");
    let no_workspace_access = workspace_dir.is_none() || permission == "none";
    let read_only = permission != "full";
    let pinned = match workspace_dir {
        Some(dir) => Some(capture_canonical_directory_identity(dir, false)?),
        None => None,
    };

    let mut system_parts = vec!["You are Aiden executing a scheduled task.".to_owned()];
    if let Ok(global_root) = capture_canonical_directory_identity(agent_dir, false)
        && let Some(global_agents) = read_cli_agents_instructions(&global_root)?
        && !global_agents.trim().is_empty()
    {
        system_parts.push(global_agents);
    }
    if !no_workspace_access
        && let Some(ref pinned_ws) = pinned
        && let Some(ws_agents) = read_cli_agents_instructions(pinned_ws)?
        && !ws_agents.trim().is_empty()
    {
        system_parts.push(ws_agents);
    }

    let runtime = CliModelRuntime::open_with_env(agent_dir, env.clone())?;
    let _settings =
        daemon_settings_manager(workspace_dir.unwrap_or(agent_dir), agent_dir, DaemonSessionWarming::default(), env);

    // Wire real workspace coding tools, optional web_search, and approved MCP tools.
    let coding_tools = if no_workspace_access {
        Vec::new()
    } else if let Some(dir) = workspace_dir {
        cli_workspace_coding_tools(dir, pinned.as_ref(), read_only, env)?
    } else {
        Vec::new()
    };
    let mut extra_tools: Vec<Arc<dyn AgentTool>> = Vec::new();
    let mut declared_tools: Vec<Tool> = coding_tools.iter().map(tool_spec_to_declaration).collect();
    if task.web_search_enabled {
        let env_pairs = raw_env_pairs(env);
        let search = serve_web_search_tool(&agent_dir.join("web-search.json"), &env_pairs)
            .ok_or_else(|| "Scheduled Web Search is unavailable.".to_owned())?;
        let tool: Arc<dyn AgentTool> = Arc::new(SpecTool(search));
        declared_tools.push(tool_declaration(tool.as_ref()));
        extra_tools.push(tool);
    }
    let _ephemeral_mcp_guard = if !task.mcp_server_ids.is_empty() {
        let (mcp_mgr, guard) = if let Some(shared) = options.shared_mcp {
            (shared, McpDisconnectGuard(None))
        } else {
            let mgr = load_cli_mcp_manager(agent_dir, env)
                .ok_or_else(|| "An approved scheduled MCP connection is unavailable.".to_owned())?;
            let guard = McpDisconnectGuard(Some(Arc::clone(&mgr)));
            (mgr, guard)
        };
        let available = mcp_mgr.configured_servers();
        for id in &task.mcp_server_ids {
            if !available.iter().any(|s| s.enabled && s.id == *id) {
                return Err("An approved scheduled MCP connection is unavailable.".to_owned());
            }
        }
        let ids_c = task.mcp_server_ids.clone();
        let mgr_c = Arc::clone(&mcp_mgr);
        let mcp_tools = tokio::task::spawn_blocking(move || mgr_c.turn_tools(Some(&ids_c), None, false).tools)
            .await
            .map_err(|e| e.to_string())?;
        for tool in mcp_tools {
            declared_tools.push(tool_declaration(tool.as_ref()));
            extra_tools.push(tool);
        }
        guard
    } else {
        McpDisconnectGuard(None)
    };

    let system_prompt = system_parts.join("\n\n");
    let mut messages =
        vec![Message::User(UserMessage { content: MessageContent::Text(task.prompt.clone()), timestamp: 0.0 })];

    let cancel = external_cancel.child_token();
    let expiry_reason: Arc<Mutex<Option<String>>> = Arc::default();
    let cancel_wd = cancel.clone();
    let reason_wd = Arc::clone(&expiry_reason);
    let wall_limit =
        options.wall_deadline.unwrap_or_else(|| Duration::from_millis(GENERATION_WATCHDOG_MAX_DURATION_MS));
    let inactivity_limit = if options.wall_deadline.is_some() {
        wall_limit + Duration::from_secs(60)
    } else {
        Duration::from_millis(GENERATION_WATCHDOG_INACTIVITY_MS)
    };
    let watchdog = GenerationWatchdog::start(inactivity_limit, wall_limit, move |reason| {
        let msg = match reason {
            WatchdogExpiry::Inactive => "Scheduled inference was inactive for five minutes.",
            WatchdogExpiry::Deadline => "Scheduled inference reached its six-hour limit.",
        };
        *lock(&reason_wd) = Some(msg.to_owned());
        cancel_wd.cancel();
    });

    let mut produced: Vec<AssistantMessage> = Vec::new();
    let mut tool_calls_used = 0usize;
    let mut turns_used = 0usize;
    let mut reply_meter = ReplyMeter::new();

    let run_result: Result<String, String> = async {
        loop {
            turns_used += 1;
            if turns_used > SCHEDULED_MAX_TURNS {
                return Err("Scheduled turn budget exhausted.".to_owned());
            }
            if cancel.is_cancelled() {
                return Err(lock(&expiry_reason)
                    .clone()
                    .unwrap_or_else(|| "Scheduled inference cancelled.".to_owned()));
            }
            assert_authority()?;
            if let Some(ref pinned_ws) = pinned {
                assert_canonical_directory_identity(pinned_ws)?;
            }
            let resolved = runtime.resolve_runtime_from_context(&task.provider_id, &task.model)?;
            let context = Context {
                system_prompt: Some(system_prompt.clone()),
                messages: messages.clone(),
                tools: if declared_tools.is_empty() { None } else { Some(declared_tools.clone()) },
            };
            let opts = SimpleStreamOptions { api_key: resolved.api_key.clone(), ..SimpleStreamOptions::default() };
            let abort = AbortHandle::new();
            let abort_c = abort.clone();
            let cancel_req = cancel.clone();
            let watch = tokio::spawn(async move {
                cancel_req.cancelled().await;
                abort_c.abort();
            });
            let msg = tokio::task::spawn_blocking(move || resolved.stream_simple(&context, &opts, abort, None, None))
                .await
                .map_err(|e| e.to_string())??;
            watch.abort();
            watchdog.record_event("message_update");
            produced.push(msg.clone());
            if msg.stop_reason == StopReason::Error || msg.stop_reason == StopReason::Aborted {
                if let Some(reason) = lock(&expiry_reason).clone() {
                    return Err(reason);
                }
                return Err(msg.error_message.unwrap_or_else(|| "Scheduled inference failed.".to_owned()));
            }
            reply_meter.next_message();
            let reply_bytes = reply_meter.finish_assistant(&msg);
            if reply_bytes > SCHEDULED_MAX_RESPONSE_BYTES {
                return Err("Scheduled response budget exhausted.".to_owned());
            }
            messages.push(Message::Assistant(msg.clone()));

            let calls: Vec<ToolCall> = msg
                .content
                .iter()
                .filter_map(|c| match c {
                    Content::ToolCall(tc) => Some(tc.clone()),
                    _ => None,
                })
                .collect();
            if calls.is_empty() {
                break;
            }
            for tc in calls {
                tool_calls_used += 1;
                if tool_calls_used > SCHEDULED_MAX_TOOL_CALLS {
                    return Err("Scheduled tool budget exhausted.".to_owned());
                }
                assert_authority()?;
                if let Some(ref pinned_ws) = pinned {
                    assert_canonical_directory_identity(pinned_ws)?;
                }
                watchdog.activity();
                let (result_text, is_error) = if let Some(spec) = coding_tools.iter().find(|s| s.name == tc.name) {
                    let spec_c = spec.clone();
                    let call = SpecToolCall::new(tc.id.clone(), Value::Object(tc.arguments.clone()));
                    let (sig, bridge) = bridge_cancel_to_abort(&cancel);
                    let res = tokio::task::spawn_blocking(move || spec_c.call(&call, Some(&sig)))
                        .await
                        .map_err(|e| e.to_string())?;
                    bridge.abort();
                    match res {
                        Ok(r) => (r.first_text().unwrap_or("").to_owned(), false),
                        Err(e) => (e.message, true),
                    }
                } else if let Some(tool) = extra_tools.iter().find(|t| t.name() == tc.name) {
                    let (sig, bridge) = bridge_cancel_to_signal(&cancel);
                    let res = tool.execute(&tc.id, tc.arguments.clone(), sig, ToolUpdates::new()).await;
                    bridge.abort();
                    match res {
                        Ok(r) => (r.first_text().unwrap_or("").to_owned(), r.is_error.unwrap_or(false)),
                        Err(e) => (e.0, true),
                    }
                } else {
                    (format!("Unknown tool: {}", tc.name), true)
                };
                messages.push(Message::ToolResult(ToolResultMessage {
                    tool_call_id: tc.id,
                    tool_name: tc.name,
                    content: vec![Content::text(result_text)],
                    details: None,
                    is_error,
                    timestamp: SystemClock::new().now_ms() as f64,
                }));
            }
        }
        let joined: String =
            produced.iter().map(assistant_text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        Ok(joined.chars().take(100_000).collect())
    }
    .await;

    watchdog.dispose();
    if !produced.is_empty() {
        let dir = agent_dir.to_path_buf();
        let task_id = task.id.clone();
        match tokio::task::spawn_blocking(move || record_usages(&dir, "scheduled", &produced)).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                eprintln!("aiden-server: failed to record usage for scheduled task {task_id}: {err}");
            }
            Err(join_err) => {
                eprintln!("aiden-server: usage recording task failed for scheduled task {task_id}: {join_err}");
            }
        }
    }
    run_result
}

/// Request payload for [`run_subagent_worker_with_env`].
pub struct SubagentWorkerRequest<'a> {
    /// Agent configuration directory.
    pub agent_dir: &'a Path,
    /// Working directory of the subagent.
    pub cwd: &'a Path,
    /// Provider id.
    pub provider_id: &'a str,
    /// Model id.
    pub model_id: &'a str,
    /// User prompt.
    pub prompt: &'a str,
    /// Trusted system prompt (workspace `AGENTS.md` and untrusted `.aiden/SYSTEM.md` are ignored).
    pub trusted_system_prompt: &'a str,
    /// Explicit child tools allowed for this subagent worker.
    pub tools: &'a [DaemonCustomTool],
    /// Captured environment snapshot used for provider credential fallback and settings.
    pub env: &'a EnvSnapshot,
    /// Cancellation token aborting the subagent loop and active provider request.
    pub cancel: CancellationToken,
}

/// Runs a subagent worker turn with its supplied child `tools`, strictly ignoring workspace
/// `AGENTS.md` and untrusted `.aiden/SYSTEM.md` / `.aiden/APPEND_SYSTEM.md`
/// (`packages/cli/src/subagent-worker.ts`).
pub async fn run_subagent_worker(
    agent_dir: &Path,
    cwd: &Path,
    provider_id: &str,
    model_id: &str,
    prompt: &str,
    trusted_system_prompt: &str,
    tools: &[DaemonCustomTool],
) -> Result<String, String> {
    let env = EnvSnapshot::capture_all();
    run_subagent_worker_with_env(SubagentWorkerRequest {
        agent_dir,
        cwd,
        provider_id,
        model_id,
        prompt,
        trusted_system_prompt,
        tools,
        env: &env,
        cancel: CancellationToken::new(),
    })
    .await
}

/// Production entrypoint for running a subagent worker turn with an explicit [`EnvSnapshot`] and
/// [`CancellationToken`].
pub async fn run_subagent_worker_with_env(request: SubagentWorkerRequest<'_>) -> Result<String, String> {
    let SubagentWorkerRequest {
        agent_dir,
        cwd,
        provider_id,
        model_id,
        prompt,
        trusted_system_prompt,
        tools,
        env,
        cancel,
    } = request;
    let _settings = subagent_worker_settings_manager(cwd, agent_dir, env);
    let runtime = CliModelRuntime::open_with_env(agent_dir, env.clone())?;
    let declared_tools: Vec<Tool> = tools
        .iter()
        .map(|t| Tool {
            name: t.name.clone(),
            description: t.description.clone(),
            parameters: t.parameters.clone(),
            constrained_sampling: None,
        })
        .collect();
    let mut messages = vec![
        Message::System(SystemMessage {
            content: MessageContent::Text(trusted_system_prompt.to_owned()),
            sections: None,
            tools_added: if declared_tools.is_empty() { None } else { Some(declared_tools) },
            tools_removed: None,
            timestamp: 0.0,
        }),
        Message::User(UserMessage { content: MessageContent::Text(prompt.to_owned()), timestamp: 0.0 }),
    ];
    let mut produced: Vec<AssistantMessage> = Vec::new();
    let mut turns = 0usize;
    loop {
        if cancel.is_cancelled() {
            return Err("Subagent worker cancelled.".to_owned());
        }
        turns += 1;
        if turns > 24 {
            return Err("Subagent turn budget exhausted.".to_owned());
        }
        let resolved = runtime.resolve_runtime_from_context(provider_id, model_id)?;
        let context = Context { system_prompt: None, messages: messages.clone(), tools: None };
        let opts = SimpleStreamOptions::default();
        let abort = AbortHandle::new();
        let abort_c = abort.clone();
        let cancel_req = cancel.clone();
        let watch = tokio::spawn(async move {
            cancel_req.cancelled().await;
            abort_c.abort();
        });
        let msg = tokio::task::spawn_blocking(move || resolved.stream_simple(&context, &opts, abort, None, None))
            .await
            .map_err(|e| e.to_string())??;
        watch.abort();
        if msg.stop_reason == StopReason::Error || msg.stop_reason == StopReason::Aborted {
            return Err(msg.error_message.unwrap_or_else(|| "Subagent worker failed.".to_owned()));
        }
        produced.push(msg.clone());
        messages.push(Message::Assistant(msg.clone()));
        let calls: Vec<ToolCall> = msg
            .content
            .iter()
            .filter_map(|c| match c {
                Content::ToolCall(tc) => Some(tc.clone()),
                _ => None,
            })
            .collect();
        if calls.is_empty() {
            break;
        }
        for tc in calls {
            let (result_text, is_error) = if let Some(tool) = tools.iter().find(|t| t.name == tc.name) {
                match (tool.execute)(tc.id.clone(), Value::Object(tc.arguments.clone()), cancel.clone()).await {
                    Ok(text) => (text, false),
                    Err(err) => (err, true),
                }
            } else {
                (format!("Unknown child tool: {}", tc.name), true)
            };
            messages.push(Message::ToolResult(ToolResultMessage {
                tool_call_id: tc.id,
                tool_name: tc.name,
                content: vec![Content::text(result_text)],
                details: None,
                is_error,
                timestamp: SystemClock::new().now_ms() as f64,
            }));
        }
    }
    Ok(produced.iter().map(assistant_text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n"))
}

/// Projects a stored chat into the Aiden Remote chat DTO (including `visuals[].fallbackText`).
pub fn project_aiden_remote_chat(chat: &Object) -> Result<Value, String> {
    project_chat(chat).map_err(|e| e.to_string())
}

/// Creates a chat inside `daemon.chat_store` using the standard `NewChat` shape.
pub fn create_daemon_chat(
    daemon: &DaemonChats,
    id: &str,
    title: &str,
    workspace_id: &str,
    bot_id: Option<&str>,
) -> Result<Object, String> {
    daemon
        .chat_store
        .create(NewChat {
            id: Some(id.to_owned()),
            title: Some(title.to_owned()),
            workspace_id: Some(workspace_id.to_owned()),
            bot_id: bot_id.map(str::to_owned),
            ..NewChat::default()
        })
        .map_err(|e| e.to_string())
}

/// Pipeline port injected into [`CliAgentSession`] at the Pi extension boundaries
/// (`convertToLlm`, `before_provider_request`, `session_before_compact`, advisor payload).
pub trait SessionPipelinePort: Send + Sync {
    /// Transforms session messages prior to provider dispatch (`convertToLlm`).
    fn convert_to_llm(&self, messages: &[Message]) -> Result<Vec<Message>, String> {
        Ok(messages.to_vec())
    }
    /// Observes or rewrites the outgoing provider request payload (`onPayload`).
    fn before_provider_request(&self, _payload: &Value, _model: &Model) -> Result<Option<Value>, String> {
        Ok(None)
    }
    /// Observes or rewrites the outgoing Advisor consultation payload.
    fn advisor_on_payload(&self, _payload: &Value, _model: &Model) -> Option<Value> {
        None
    }
    /// Invoked before manual compaction (`session_before_compact`).
    fn before_compact(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Default no-op [`SessionPipelinePort`].
pub struct DefaultSessionPipeline;

impl SessionPipelinePort for DefaultSessionPipeline {}

/// Direct CLI agent session wired with authority revalidation across every dispatch boundary.
pub struct CliAgentSession {
    runtime: CliModelRuntime,
    model: Model,
    api_key: Option<String>,
    authority: Option<CliAuthorityCheck>,
    pipeline: Arc<dyn SessionPipelinePort>,
    advisor_enabled: bool,
    messages: Vec<Message>,
    /// Recorded terminal assistant messages.
    pub assistant_messages: Vec<AssistantMessage>,
}

impl CliAgentSession {
    /// Creates a direct session wired with authority revalidation across every dispatch stage.
    pub fn new(
        runtime: CliModelRuntime,
        model: Model,
        api_key: Option<String>,
        authority: Option<CliAuthorityCheck>,
    ) -> Self {
        Self::with_pipeline(runtime, model, api_key, authority, Arc::new(DefaultSessionPipeline))
    }

    /// Creates a direct session with an injected [`SessionPipelinePort`].
    pub fn with_pipeline(
        runtime: CliModelRuntime,
        model: Model,
        api_key: Option<String>,
        authority: Option<CliAuthorityCheck>,
        pipeline: Arc<dyn SessionPipelinePort>,
    ) -> Self {
        if let Some(check) = &authority {
            runtime.bind_authority(Arc::clone(check));
        }
        Self {
            runtime,
            model,
            api_key,
            authority,
            pipeline,
            advisor_enabled: false,
            messages: Vec::new(),
            assistant_messages: Vec::new(),
        }
    }

    /// Enables the Advisor tool on this session.
    pub fn with_advisor(mut self, enabled: bool) -> Self {
        self.advisor_enabled = enabled;
        self
    }

    /// Executes one prompt turn, recording an error assistant message if authority fails at any stage.
    pub async fn prompt(&mut self, text: &str) {
        self.messages
            .push(Message::User(UserMessage { content: MessageContent::Text(text.to_owned()), timestamp: 0.0 }));
        let mut loop_guard = 0usize;
        while loop_guard < 4 {
            loop_guard += 1;
            let converted = match self.pipeline.convert_to_llm(&self.messages) {
                Ok(msgs) => msgs,
                Err(e) => {
                    self.push_error(e);
                    return;
                }
            };
            if let Some(check) = &self.authority
                && let Err(e) = check()
            {
                self.push_error(e);
                return;
            }
            let runtime = self.runtime.clone();
            let provider = self.model.provider.clone();
            let model_id = self.model.id.clone();
            let tools = if self.advisor_enabled {
                Some(vec![Tool {
                    name: "advisor".to_owned(),
                    description: "Request one second opinion from another model.".to_owned(),
                    parameters: json!({"type": "object", "properties": {"providerId": {"type": "string"}, "modelId": {"type": "string"}}}),
                    constrained_sampling: None,
                }])
            } else {
                None
            };
            let pipeline_c = Arc::clone(&self.pipeline);
            let res = tokio::task::spawn_blocking(move || -> Result<AssistantMessage, String> {
                let resolved = runtime.resolve_runtime_from_context(&provider, &model_id)?;
                let context = Context { system_prompt: None, messages: converted, tools };
                let opts = SimpleStreamOptions { api_key: resolved.api_key.clone(), ..SimpleStreamOptions::default() };
                let on_payload_err: Arc<Mutex<Option<String>>> = Arc::default();
                let err_capture = Arc::clone(&on_payload_err);
                let on_payload: Box<PayloadFn> = Box::new(move |payload: &Value, model: &Model| {
                    match pipeline_c.before_provider_request(payload, model) {
                        Ok(updated) => updated,
                        Err(e) => {
                            *lock(&err_capture) = Some(e);
                            None
                        }
                    }
                });
                let msg =
                    resolved.stream_simple(&context, &opts, AbortHandle::new(), None, Some(on_payload.as_ref()))?;
                if let Some(e) = lock(&on_payload_err).take() {
                    return Err(e);
                }
                Ok(msg)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));

            let assistant = match res {
                Ok(m) => m,
                Err(e) => {
                    self.push_error(e);
                    return;
                }
            };
            self.messages.push(Message::Assistant(assistant.clone()));
            self.assistant_messages.push(assistant.clone());
            let tool_calls: Vec<ToolCall> = assistant
                .content
                .iter()
                .filter_map(|c| match c {
                    Content::ToolCall(tc) => Some(tc.clone()),
                    _ => None,
                })
                .collect();
            if tool_calls.is_empty() {
                return;
            }
            for tc in tool_calls {
                if tc.name == "advisor" && self.advisor_enabled {
                    let target_p = tc.arguments.get("providerId").and_then(Value::as_str).unwrap_or("").to_owned();
                    let target_m = tc.arguments.get("modelId").and_then(Value::as_str).unwrap_or("").to_owned();
                    let rt = self.runtime.clone();
                    let conv = self.messages.clone();
                    let pipe = Arc::clone(&self.pipeline);
                    let adv_res = tokio::task::spawn_blocking(move || {
                        let on_payload: Box<PayloadFn> =
                            Box::new(move |p: &Value, m: &Model| pipe.advisor_on_payload(p, m));
                        run_advisor_consultation(
                            &rt,
                            &target_p,
                            &target_m,
                            &conv,
                            Some(on_payload.as_ref()),
                            AbortHandle::new(),
                        )
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                    match adv_res {
                        Ok(guidance) => {
                            self.messages.push(Message::ToolResult(ToolResultMessage {
                                tool_call_id: tc.id,
                                tool_name: tc.name,
                                content: vec![Content::text(guidance)],
                                details: None,
                                is_error: false,
                                timestamp: 0.0,
                            }));
                        }
                        Err(e) => {
                            self.push_error(e);
                            return;
                        }
                    }
                }
            }
        }
    }

    /// Triggers manual compaction (guarded by the runtime's stream-dispatch authority check even
    /// when `assert_authority` is not passed explicitly).
    pub async fn compact(&mut self) -> Result<String, String> {
        self.pipeline.before_compact()?;
        let runtime = self.runtime.clone();
        let model = self.model.clone();
        let api_key = self.api_key.clone();
        let msgs = self.messages.clone();
        let res = tokio::task::spawn_blocking(move || {
            compact_without_memory_facts(CompactionInput {
                runtime: &runtime,
                model: &model,
                api_key: api_key.as_deref(),
                messages_to_summarize: &msgs,
                told_facts: &HashSet::new(),
                approved_facts: &[],
                cached_prefix: None,
                branch_entries: &[],
                assert_authority: None,
                abort: AbortHandle::new(),
            })
        })
        .await
        .map_err(|e| e.to_string())?;
        match res {
            Ok(Some(summary)) => Ok(summary),
            Ok(None) | Err(_) => Err("Compaction cancelled".to_owned()),
        }
    }

    fn push_error(&mut self, message: String) {
        let mut msg = AssistantMessage::pending(&self.model, 0.0);
        msg.stop_reason = StopReason::Error;
        msg.error_message = Some(message);
        self.assistant_messages.push(msg);
    }
}
