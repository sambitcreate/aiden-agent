//! Subagent shell approval broker and model-facing output normalization
//! (1:1 port of `main/services/subagents/subagent-shell.ts` + `model-text.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::coordinator::AbortSignal;
use aiden_approvals::gate::GateAccess;
use aiden_core::{Clock, SystemClock};
use aiden_json::{Object, Value};
use aiden_subagents::approval_v2::{
    PrepareSubagentApprovalV2Input, SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS, SubagentApprovalLedgerV2,
    SubagentRunGrantV2,
};
use aiden_subagents::authority_v2::{SubagentAuthorityV2, subagent_authority_digest_v2};
use aiden_subagents::effect_v2::{
    DurableSubagentEffectKindV2, DurableSubagentEffectOwnerV2, DurableSubagentEffectStateV2,
    FinishDurableSubagentEffectV2Input, PrepareDurableSubagentEffectV2Input,
};
use aiden_subagents::outbound_approval_v2::same_subagent_authority_binding_v2;
use aiden_subagents::wire::SubagentExecutionModeV2;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::abort::{CancellationReasonExt, any_cancellation};
use uuid::Uuid;

use crate::file_mutation::workspace_write::{
    SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT, SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT,
    SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT, SubagentRunGrantApprovalDetails, WorkspaceOperationAdmission,
    WorkspaceOperationRegistry, WorkspacePermission, WorkspaceRecord, approval_display_label,
    subagent_workspace_revision_v2,
};
use crate::mcp::mutation::SubagentMcpMutationJournalV2;
use crate::shell::runner_io::{
    RunSubagentShellInput, SUBAGENT_SHELL_STREAM_BYTES, SubagentShellOutcome, SubagentShellResult,
    SubagentShellWorkspaceRoot, is_forbidden_shell_command_code_point, pin_subagent_shell_workspace_root,
    run_subagent_shell_production_inert,
};

pub const SUBAGENT_RUN_COMMAND_TOOL_NAME: &str = "run_command";
pub const SUBAGENT_SHELL_MODEL_COMMAND_CHARS: usize = 16_384;
pub const SUBAGENT_SHELL_RUNTIME_COMMAND_BYTES: usize = 32 * 1024;
pub const SUBAGENT_SHELL_TIMEOUT_MS: u32 = 120_000;
pub const SUBAGENT_SHELL_APPROVAL_WINDOW_MS: i64 = 60_000;
pub const SUBAGENT_SHELL_MODEL_RESULT_CHARS: usize = 20_000;
const DIGEST_PREFIX: usize = 12;

static RE_ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07]*(?:\x07|\x1b\\)|[()][0-2A-Z])").unwrap_or_else(|_| unreachable!())
});
static RE_UNSAFE_CTRL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]").unwrap_or_else(|_| unreachable!()));

/// `normalizeSubagentModelText`.
pub fn normalize_subagent_model_text(value: &str) -> String {
    let lf = value.replace("\r\n", "\n").replace('\r', "\n");
    let no_ansi = RE_ANSI.replace_all(&lf, "");
    RE_UNSAFE_CTRL.replace_all(&no_ansi, " ").into_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentShellProfile {
    pub executable: &'static str,
    pub arguments: &'static [&'static str],
    pub display: &'static str,
}

/// `subagentShellProfile`.
pub fn subagent_shell_profile(platform: Option<&str>) -> SubagentShellProfile {
    let is_darwin = match platform {
        Some(p) => p == "darwin",
        None => cfg!(target_os = "macos"),
    };
    if is_darwin {
        SubagentShellProfile { executable: "/bin/zsh", arguments: &["-f", "-c"], display: "/bin/zsh -f -c" }
    } else {
        SubagentShellProfile { executable: "/bin/sh", arguments: &["-c"], display: "/bin/sh -c" }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentShellApprovalDetails {
    pub kind: String,
    pub child_label: String,
    pub command: String,
    pub initial_cwd: String,
    pub shell: String,
    pub argument_digest_prefix: String,
    pub root_digest_prefix: String,
    pub effect_digest_prefix: String,
    pub timeout_ms: u32,
    pub stdout_limit_bytes: usize,
    pub stderr_limit_bytes: usize,
    pub workspace_label: String,
    pub is_managed_worktree: bool,
    pub worktree_label: Option<String>,
    pub environment_profile: String,
    pub os_sandboxed: bool,
    pub rollback_available: bool,
    pub output_sent_to_model: bool,
    pub arbitrary_network_available: bool,
    pub detached_processes_may_survive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ShellApprovalDetails {
    Exact(SubagentShellApprovalDetails),
    RunGrant(SubagentRunGrantApprovalDetails),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellApprovalDescriptor {
    pub stream_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
    pub details: ShellApprovalDetails,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellBeforeToolCallBlock {
    pub block: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShellBeforeToolCallContext {
    pub tool_call_id: String,
    pub tool_name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShellExecuteInput {
    pub tool_call_id: String,
    pub tool_name: String,
    pub arguments: Value,
    pub signal: Option<CancellationToken>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellToolExecutionResult {
    pub text: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShellToolDescriptor {
    pub name: String,
    pub label: String,
    pub description: String,
    pub parameters: Value,
}

/// `createSubagentShellTool`.
pub fn create_subagent_shell_tool(implementer: bool) -> ShellToolDescriptor {
    ShellToolDescriptor {
        name: SUBAGENT_RUN_COMMAND_TOOL_NAME.to_owned(),
        label: "Run approved host command".to_owned(),
        description: if implementer {
            "Run a command with full host-user authority under this run's shell grant. Minimal environment only; no OS sandbox or rollback."
        } else {
            "Run one exact command with full host-user authority after attended Allow once approval. Minimal environment only; no OS sandbox or rollback."
        }
        .to_owned(),
        parameters: aiden_json::json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": SUBAGENT_SHELL_MODEL_COMMAND_CHARS,
                    "description": "Exact command bytes. Multiline is allowed; controls and ambiguous text are rejected."
                }
            },
            "required": ["command"],
            "additionalProperties": false
        }),
    }
}

pub type ShellCurrentAuthorityFn = Arc<dyn Fn(&str) -> Option<SubagentAuthorityV2> + Send + Sync>;
pub type ShellCurrentWorkspaceFn =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Option<WorkspaceRecord>> + Send>> + Send + Sync>;
pub type ShellValidateWorkspaceFn =
    Arc<dyn Fn(WorkspaceRecord) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;
pub type ShellRequestApprovalFn = Arc<
    dyn Fn(
            ShellApprovalDescriptor,
            CancellationToken,
            String,
        ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>
        + Send
        + Sync,
>;
pub type RunShellFn = Arc<
    dyn Fn(RunSubagentShellInput) -> Pin<Box<dyn Future<Output = Result<SubagentShellResult, String>> + Send>>
        + Send
        + Sync,
>;
pub type ShellClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;
pub type ShellUuidFn = Arc<dyn Fn() -> String + Send + Sync>;

pub struct SubagentShellBrokerV2Input {
    pub authority: SubagentAuthorityV2,
    pub child_id: String,
    pub child_label: String,
    pub workspace: WorkspaceRecord,
    pub parent_permission: Option<WorkspacePermission>,
    pub workspace_root: String,
    pub ledger: Arc<Mutex<SubagentApprovalLedgerV2>>,
    pub journal: Arc<dyn SubagentMcpMutationJournalV2>,
    pub current_authority: ShellCurrentAuthorityFn,
    pub current_workspace: ShellCurrentWorkspaceFn,
    pub validate_workspace: ShellValidateWorkspaceFn,
    pub request_approval: ShellRequestApprovalFn,
    pub run_shell: Option<RunShellFn>,
    pub binary: Option<PathBuf>,
    pub run_signal: Option<CancellationToken>,
    pub implementer_run_grant: bool,
    /// The run's own grant, which its acceptance check uses after this broker has shut down. Its
    /// owner revokes it when the run ends.
    pub pre_granted_run_grant: Option<Arc<SubagentRunGrantV2>>,
    pub registry: Option<Arc<WorkspaceOperationRegistry>>,
    pub now: Option<ShellClockFn>,
    pub random_uuid: Option<ShellUuidFn>,
    pub platform: Option<String>,
}

fn fields_digest(domain: &str, fields: &[&str]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    for field in fields {
        let bytes = field.as_bytes();
        hasher.update((bytes.len() as u32).to_be_bytes());
        hasher.update(bytes);
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn plain_command_arguments(value: &Value) -> Result<String, String> {
    let Some(obj) = value.as_object() else {
        return Err("Invalid shell arguments.".to_owned());
    };
    if obj.len() != 1 {
        return Err("Invalid shell arguments.".to_owned());
    }
    let Some(cmd) = obj.get("command").and_then(Value::as_str) else {
        return Err("Invalid shell arguments.".to_owned());
    };
    if cmd.trim().is_empty()
        || cmd.len() > SUBAGENT_SHELL_RUNTIME_COMMAND_BYTES
        || cmd.chars().any(|c| is_forbidden_shell_command_code_point(c as u32))
    {
        return Err("Invalid shell command.".to_owned());
    }
    Ok(cmd.to_owned())
}

fn shell_effect_digest(
    command: &str,
    root: &SubagentShellWorkspaceRoot,
    authority: &SubagentAuthorityV2,
    child_id: &str,
    tool_call_id: &str,
    expires_at: i64,
    shell: &SubagentShellProfile,
) -> String {
    let stdout_str = format!("stdout={SUBAGENT_SHELL_STREAM_BYTES}");
    let stderr_str = format!("stderr={SUBAGENT_SHELL_STREAM_BYTES}");
    let timeout_str = format!("timeout={SUBAGENT_SHELL_TIMEOUT_MS}");
    let exp_str = expires_at.to_string();
    let mut fields: Vec<&str> = vec![command, &root.path, &root.device, &root.inode, shell.executable];
    fields.extend(shell.arguments.iter().copied());
    fields.extend([
        "aiden-subagent",
        "minimal-private-0700-v1",
        "stdin=/dev/null",
        &stdout_str,
        &stderr_str,
        &timeout_str,
        &authority.tree_root_id,
        &authority.run_id,
        child_id,
        &authority.chat_id,
        &authority.workspace_id,
        tool_call_id,
        &exp_str,
        "rollout=phase5e-v1",
    ]);
    fields_digest("aiden-subagent-shell-effect-v2", &fields)
}

fn terminal_digest(state: &str, text: &str) -> String {
    fields_digest("aiden-subagent-shell-terminal-v2", &[state, text])
}

fn bounded_stream(label: &str, value: &str) -> String {
    let safe = normalize_subagent_model_text(value);
    let allowance = (SUBAGENT_SHELL_MODEL_RESULT_CHARS - 512) / 2;
    if safe.chars().count() <= allowance {
        return format!("{label}:\n{}", if safe.is_empty() { "(empty)" } else { safe.as_str() });
    }
    let half = (allowance - 80) / 2;
    let prefix: String = safe.chars().take(half).collect();
    let total_chars = safe.chars().count();
    let suffix: String = safe.chars().skip(total_chars.saturating_sub(half)).collect();
    format!("{label}:\n{prefix}\n… output truncated …\n{suffix}")
}

fn model_result(result: &SubagentShellResult) -> String {
    let mut lines = vec![format!("Shell outcome: {}", result.outcome.as_str())];
    if let Some(code) = result.exit_code {
        lines.push(format!("Exit code: {code}"));
    }
    if let Some(sig) = result.signal {
        lines.push(format!("Signal: {sig}"));
    }
    lines.push(format!("Cleanup confirmed: {}", if result.cleanup_confirmed { "yes" } else { "no" }));
    let text = format!(
        "{}\n\n{}\n\n{}",
        lines.join("\n"),
        bounded_stream("Untrusted stdout", &result.stdout),
        bounded_stream("Untrusted stderr", &result.stderr),
    );
    text.chars().take(SUBAGENT_SHELL_MODEL_RESULT_CHARS).collect()
}

fn bridge_cancellation_to_abort(token: &CancellationToken) -> AbortSignal {
    let abort = AbortSignal::new();
    if token.is_cancelled() {
        abort.abort();
    } else {
        let abort_c = abort.clone();
        let tok = token.clone();
        tokio::spawn(async move {
            tok.cancelled().await;
            abort_c.abort();
        });
    }
    abort
}

struct PendingShell {
    approval_id: String,
    command: String,
    effect_digest: String,
    authority_digest: String,
    root: SubagentShellWorkspaceRoot,
    expires_at: i64,
    ledger_input: PrepareSubagentApprovalV2Input,
    admission: WorkspaceOperationAdmission,
    owner: DurableSubagentEffectOwnerV2,
}

struct ShellBrokerState {
    pending: HashMap<String, PendingShell>,
    shutting_down: bool,
}

struct InFlightGuard {
    count: Arc<AtomicUsize>,
    done: Arc<Notify>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if self.count.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.done.notify_waiters();
        }
    }
}

/// `createSubagentShellBrokerV2`.
pub struct SubagentShellBrokerV2 {
    authority: SubagentAuthorityV2,
    child_id: String,
    child_label: String,
    workspace: WorkspaceRecord,
    workspace_root: String,
    grant_permission: GateAccess,
    run_grant: Option<Arc<SubagentRunGrantV2>>,
    /// The grant belongs to the run, not to this broker.
    shares_run_grant: bool,
    ledger: Arc<Mutex<SubagentApprovalLedgerV2>>,
    journal: Arc<dyn SubagentMcpMutationJournalV2>,
    current_authority: ShellCurrentAuthorityFn,
    current_workspace: ShellCurrentWorkspaceFn,
    validate_workspace: ShellValidateWorkspaceFn,
    request_approval: ShellRequestApprovalFn,
    run_shell: RunShellFn,
    binary: Option<PathBuf>,
    run_signal: Option<CancellationToken>,
    registry: Arc<WorkspaceOperationRegistry>,
    now: ShellClockFn,
    random_uuid: ShellUuidFn,
    shell: SubagentShellProfile,
    stop: CancellationToken,
    state: Mutex<ShellBrokerState>,
    in_flight: Arc<AtomicUsize>,
    in_flight_done: Arc<Notify>,
    stopping: tokio::sync::OnceCell<()>,
}

impl SubagentShellBrokerV2 {
    pub fn new(input: SubagentShellBrokerV2Input) -> Result<Self, String> {
        let valid_exec = input.authority.execution == SubagentExecutionModeV2::Foreground
            || (input.authority.execution == SubagentExecutionModeV2::Background
                && input.authority.depth == 1
                && input.authority.parent_run_id.is_none());
        if !valid_exec
            || !input.authority.capabilities.shell
            || input.workspace.folder_path.as_deref() != Some(input.workspace_root.as_str())
            || subagent_workspace_revision_v2(&input.workspace) != input.authority.workspace_revision
        {
            return Err("Subagent shell authority is unavailable.".to_owned());
        }
        let now: ShellClockFn = input.now.unwrap_or_else(|| {
            let c = SystemClock::new();
            Arc::new(move || c.now_ms())
        });
        let parent_perm = input.parent_permission.unwrap_or(input.workspace.permission);
        let grant_permission =
            if input.workspace.permission == WorkspacePermission::Full && parent_perm == WorkspacePermission::Full {
                GateAccess::Full
            } else {
                GateAccess::Ask
            };
        let shares_run_grant = input.pre_granted_run_grant.is_some();
        let run_grant = if let Some(pre) = input.pre_granted_run_grant {
            Some(pre)
        } else if input.implementer_run_grant {
            let run_abort = input.run_signal.as_ref().map(bridge_cancellation_to_abort);
            Some(Arc::new(SubagentRunGrantV2::with_clock(
                &input.authority,
                grant_permission,
                run_abort,
                Arc::clone(&now),
            )))
        } else {
            None
        };
        let random_uuid: ShellUuidFn = input.random_uuid.unwrap_or_else(|| Arc::new(|| Uuid::new_v4().to_string()));
        let registry = input.registry.unwrap_or_else(|| Arc::new(WorkspaceOperationRegistry::new()));
        let run_shell: RunShellFn =
            input.run_shell.unwrap_or_else(|| Arc::new(|req| Box::pin(run_subagent_shell_production_inert(req))));
        let shell = subagent_shell_profile(input.platform.as_deref());

        Ok(Self {
            authority: input.authority,
            child_id: input.child_id,
            child_label: input.child_label,
            workspace: input.workspace,
            workspace_root: input.workspace_root,
            grant_permission,
            run_grant,
            shares_run_grant,
            ledger: input.ledger,
            journal: input.journal,
            current_authority: input.current_authority,
            current_workspace: input.current_workspace,
            validate_workspace: input.validate_workspace,
            request_approval: input.request_approval,
            run_shell,
            binary: input.binary,
            run_signal: input.run_signal,
            registry,
            now,
            random_uuid,
            shell,
            stop: CancellationToken::new(),
            state: Mutex::new(ShellBrokerState { pending: HashMap::new(), shutting_down: false }),
            in_flight: Arc::new(AtomicUsize::new(0)),
            in_flight_done: Arc::new(Notify::new()),
            stopping: tokio::sync::OnceCell::new(),
        })
    }

    fn track_in_flight(&self) -> InFlightGuard {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        InFlightGuard { count: Arc::clone(&self.in_flight), done: Arc::clone(&self.in_flight_done) }
    }

    fn live_authority(&self) -> Result<SubagentAuthorityV2, String> {
        let current = (self.current_authority)(&self.authority.run_id);
        let Some(curr) = current else {
            return Err("Subagent shell authority expired or was revoked.".to_owned());
        };
        if !same_subagent_authority_binding_v2(&self.authority, Some(&curr))
            || curr.expires_at <= (self.now)()
            || !curr.capabilities.shell
        {
            return Err("Subagent shell authority expired or was revoked.".to_owned());
        }
        Ok(curr)
    }

    async fn live_workspace(&self) -> Result<WorkspaceRecord, String> {
        let ws = (self.current_workspace)(self.authority.workspace_id.clone()).await;
        let Some(ws) = ws else {
            return Err("Subagent shell workspace changed.".to_owned());
        };
        if ws.folder_path.as_deref() != Some(self.workspace_root.as_str())
            || subagent_workspace_revision_v2(&ws) != self.authority.workspace_revision
        {
            return Err("Subagent shell workspace changed.".to_owned());
        }
        (self.validate_workspace)(ws.clone()).await?;
        Ok(ws)
    }

    async fn cancel_pending(&self, prepared: &PendingShell) {
        self.ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .deny(&prepared.approval_id, &self.authority.owner_document_id);
        self.journal.cancel_effect_before_dispatch(prepared.owner.clone(), None).await.ok();
        prepared.admission.release();
    }

    pub async fn before_tool_call(
        &self,
        context: ShellBeforeToolCallContext,
        caller_signal: Option<&CancellationToken>,
    ) -> Option<ShellBeforeToolCallBlock> {
        let _guard = self.track_in_flight();
        if context.tool_name != SUBAGENT_RUN_COMMAND_TOOL_NAME {
            return None;
        }
        {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.shutting_down || st.pending.contains_key(&context.tool_call_id) {
                return Some(ShellBeforeToolCallBlock {
                    block: true,
                    reason: "This subagent shell call is unavailable.".to_owned(),
                });
            }
        }
        let admission = self.registry.admit(&self.authority.workspace_id);
        let adm_tok = admission.token();
        let signal = any_cancellation(&[Some(&self.stop), caller_signal, self.run_signal.as_ref(), Some(&adm_tok)]);
        let mut prepared_opt: Option<PendingShell> = None;

        let res: Result<Option<ShellBeforeToolCallBlock>, ()> = async {
            let command = plain_command_arguments(&context.arguments).map_err(|_| ())?;
            let authority = self.live_authority().map_err(|_| ())?;
            let workspace = self.live_workspace().await.map_err(|_| ())?;
            let root = pin_subagent_shell_workspace_root(&self.workspace_root).map_err(|_| ())?;
            let window_ms = if authority.execution == SubagentExecutionModeV2::Background {
                SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS
            } else {
                SUBAGENT_SHELL_APPROVAL_WINDOW_MS
            };
            let expires_at = authority.expires_at.min((self.now)() + window_ms);
            let arg_digest = fields_digest("aiden-subagent-shell-argument-v2", &[&command]);
            let root_digest = fields_digest("aiden-subagent-shell-root-v2", &[&root.path, &root.device, &root.inode]);
            let eff_digest = shell_effect_digest(
                &command,
                &root,
                &authority,
                &self.child_id,
                &context.tool_call_id,
                expires_at,
                &self.shell,
            );
            let auth_digest = subagent_authority_digest_v2(&authority);
            let mut ledger_args = Object::new();
            ledger_args.insert("argumentDigest", Value::from(arg_digest.as_str()));
            ledger_args.insert("effectDigest", Value::from(eff_digest.as_str()));
            ledger_args.insert("rootDigest", Value::from(root_digest.as_str()));
            let ledger_input = PrepareSubagentApprovalV2Input {
                tree_root_id: authority.tree_root_id.clone(),
                run_id: authority.run_id.clone(),
                child_id: self.child_id.clone(),
                chat_id: authority.chat_id.clone(),
                workspace_id: authority.workspace_id.clone(),
                owner_document_id: authority.owner_document_id.clone(),
                tool_call_id: context.tool_call_id.clone(),
                tool_name: SUBAGENT_RUN_COMMAND_TOOL_NAME.to_owned(),
                authority_revision: authority.authority_revision,
                arguments: Value::Object(ledger_args),
                expires_at,
            };
            let (approval_id, _) = {
                let mut ledger = self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                ledger.prepare(&ledger_input).map_err(|_| ())?
            };
            let effect_id = format!("effect-{}", (self.random_uuid)());
            let owner = DurableSubagentEffectOwnerV2 {
                effect_id: effect_id.clone(),
                approval_id: approval_id.clone(),
                run_id: authority.run_id.clone(),
                chat_id: authority.chat_id.clone(),
            };
            let prepared = PendingShell {
                approval_id: approval_id.clone(),
                command: command.clone(),
                effect_digest: eff_digest.clone(),
                authority_digest: auth_digest.clone(),
                root: root.clone(),
                expires_at,
                ledger_input: ledger_input.clone(),
                admission,
                owner: owner.clone(),
            };
            self.journal
                .prepare_effect(PrepareDurableSubagentEffectV2Input {
                    effect_id,
                    approval_id: approval_id.clone(),
                    run_id: authority.run_id.clone(),
                    chat_id: authority.chat_id.clone(),
                    child_id: self.child_id.clone(),
                    tool_call_id: context.tool_call_id.clone(),
                    tool_name: SUBAGENT_RUN_COMMAND_TOOL_NAME.to_owned(),
                    effect_kind: DurableSubagentEffectKindV2::Shell,
                    argument_digest: arg_digest.clone(),
                    effect_digest: eff_digest.clone(),
                    authority_digest: auth_digest.clone(),
                    expires_at,
                })
                .await
                .map_err(|_| ())?;
            prepared_opt = Some(prepared);

            let worktree = self.workspace.managed_worktree.as_ref();
            let allowed = if let Some(ref rg) = self.run_grant {
                let grant_details = SubagentRunGrantApprovalDetails {
                    kind: "subagent-run-grant".to_owned(),
                    lane: "shell".to_owned(),
                    run_id: authority.run_id.clone(),
                    child_label: approval_display_label(
                        &self.child_label,
                        SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT,
                        "Subagent",
                    ),
                    workspace_label: approval_display_label(
                        &workspace.name,
                        SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT,
                        "Workspace",
                    ),
                    worktree_label: worktree.map(|wt| {
                        approval_display_label(
                            &wt.branch,
                            SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT,
                            "Managed worktree",
                        )
                    }),
                    is_managed_worktree: worktree.is_some(),
                    workspace_revision_prefix: authority.workspace_revision
                        [..12.min(authority.workspace_revision.len())]
                        .to_owned(),
                    full_host_access: true,
                    no_rollback: true,
                };
                let desc = ShellApprovalDescriptor {
                    stream_id: authority.generation_id.clone(),
                    tool_call_id: context.tool_call_id.clone(),
                    tool_name: SUBAGENT_RUN_COMMAND_TOOL_NAME.to_owned(),
                    summary: format!("Allow shell for this subagent run: {}", self.child_label),
                    details: ShellApprovalDetails::RunGrant(grant_details),
                };
                let req = Arc::clone(&self.request_approval);
                let sig = signal.clone();
                let owner_doc = authority.owner_document_id.clone();
                rg.ensure(&authority, self.grant_permission, move || req(desc, sig, owner_doc)).await
            } else {
                let details = SubagentShellApprovalDetails {
                    kind: "subagent-shell".to_owned(),
                    child_label: self.child_label.clone(),
                    command,
                    initial_cwd: root.path.clone(),
                    shell: self.shell.display.to_owned(),
                    argument_digest_prefix: arg_digest[..DIGEST_PREFIX].to_owned(),
                    root_digest_prefix: root_digest[..DIGEST_PREFIX].to_owned(),
                    effect_digest_prefix: eff_digest[..DIGEST_PREFIX].to_owned(),
                    timeout_ms: SUBAGENT_SHELL_TIMEOUT_MS,
                    stdout_limit_bytes: SUBAGENT_SHELL_STREAM_BYTES,
                    stderr_limit_bytes: SUBAGENT_SHELL_STREAM_BYTES,
                    workspace_label: self.workspace.name.clone(),
                    is_managed_worktree: worktree.is_some(),
                    worktree_label: worktree.map(|wt| wt.branch.clone()),
                    environment_profile: "minimal-private-0700-v1".to_owned(),
                    os_sandboxed: false,
                    rollback_available: false,
                    output_sent_to_model: true,
                    arbitrary_network_available: true,
                    detached_processes_may_survive: true,
                };
                let desc = ShellApprovalDescriptor {
                    stream_id: authority.generation_id.clone(),
                    tool_call_id: context.tool_call_id.clone(),
                    tool_name: SUBAGENT_RUN_COMMAND_TOOL_NAME.to_owned(),
                    summary: format!("Run a full-host command for {}", self.child_label),
                    details: ShellApprovalDetails::Exact(details),
                };
                (self.request_approval)(desc, signal.clone(), authority.owner_document_id.clone())
                    .await
                    .map_err(|_| ())?
            };

            if !allowed || signal.abort_reason().is_some() {
                if let Some(ref p) = prepared_opt {
                    self.cancel_pending(p).await;
                }
                return Ok(Some(ShellBeforeToolCallBlock {
                    block: true,
                    reason: if allowed {
                        "This shell call was cancelled.".to_owned()
                    } else {
                        "The user denied this shell call.".to_owned()
                    },
                }));
            }

            let current = self.live_authority().map_err(|_| ())?;
            self.live_workspace().await.map_err(|_| ())?;
            let repinned = pin_subagent_shell_workspace_root(&self.workspace_root).map_err(|_| ())?;
            let auth_ok = repinned == root
                && subagent_authority_digest_v2(&current) == auth_digest
                && self.ledger.lock().unwrap_or_else(std::sync::PoisonError::into_inner).authorize(
                    &approval_id,
                    &current.owner_document_id,
                    &ledger_input,
                );
            if !auth_ok {
                if let Some(ref p) = prepared_opt {
                    self.cancel_pending(p).await;
                }
                return Ok(Some(ShellBeforeToolCallBlock {
                    block: true,
                    reason: "This shell approval expired or changed.".to_owned(),
                }));
            }
            self.journal.authorize_effect(owner).await.map_err(|_| ())?;
            if signal.abort_reason().is_some() {
                if let Some(ref p) = prepared_opt {
                    self.cancel_pending(p).await;
                }
                return Ok(Some(ShellBeforeToolCallBlock {
                    block: true,
                    reason: "This shell call was cancelled.".to_owned(),
                }));
            }
            if let Some(p) = prepared_opt.take() {
                self.state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .pending
                    .insert(context.tool_call_id.clone(), p);
            }
            Ok(None)
        }
        .await;

        match res {
            Ok(block_opt) => block_opt,
            Err(()) => {
                if let Some(ref p) = prepared_opt {
                    self.cancel_pending(p).await;
                }
                Some(ShellBeforeToolCallBlock {
                    block: true,
                    reason: "This shell call could not be prepared safely.".to_owned(),
                })
            }
        }
    }

    pub async fn execute(&self, input: ShellExecuteInput) -> Result<ShellToolExecutionResult, String> {
        let _guard = self.track_in_flight();
        let prepared = {
            self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pending.remove(&input.tool_call_id)
        };
        let Some(prepared) = prepared else {
            return Err("This shell call has no live one-shot approval.".to_owned());
        };
        if input.tool_name != SUBAGENT_RUN_COMMAND_TOOL_NAME {
            self.cancel_pending(&prepared).await;
            return Err("This shell call has no live one-shot approval.".to_owned());
        }

        let op_controller = CancellationToken::new();
        let adm_tok = prepared.admission.token();
        let signal = any_cancellation(&[
            Some(&self.stop),
            Some(&op_controller),
            input.signal.as_ref(),
            self.run_signal.as_ref(),
            Some(&adm_tok),
        ]);
        let mut dispatch_started = false;
        let mut terminal = false;

        let finish_unknown = |journal: Arc<dyn SubagentMcpMutationJournalV2>, owner: DurableSubagentEffectOwnerV2| async move {
            journal
                .finish_effect(FinishDurableSubagentEffectV2Input {
                    effect_id: owner.effect_id,
                    approval_id: owner.approval_id,
                    run_id: owner.run_id,
                    chat_id: owner.chat_id,
                    state: DurableSubagentEffectStateV2::Unknown,
                    terminal_digest: terminal_digest("unknown", "Shell outcome or cleanup is unconfirmed."),
                })
                .await
                .ok();
        };

        let exec_res: Result<ShellToolExecutionResult, String> = async {
            let command = plain_command_arguments(&input.arguments)?;
            let authority = self.live_authority()?;
            self.live_workspace().await?;
            let root = pin_subagent_shell_workspace_root(&self.workspace_root)?;
            let run_grant_ok = self.run_grant.as_ref().is_none_or(|rg| rg.valid(&authority, self.grant_permission));
            let consumed = command == prepared.command
                && root == prepared.root
                && signal.abort_reason().is_none()
                && prepared.expires_at > (self.now)()
                && subagent_authority_digest_v2(&authority) == prepared.authority_digest
                && run_grant_ok
                && self
                    .ledger
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .consume(&prepared.approval_id, &prepared.ledger_input);
            if !consumed {
                return Err("The shell approval expired or changed.".to_owned());
            }
            self.journal.mark_effect_dispatch_started(prepared.owner.clone()).await?;
            dispatch_started = true;

            self.live_authority()?;
            if prepared.expires_at <= (self.now)() {
                return Err("The shell approval expired or changed.".to_owned());
            }
            let result = (self.run_shell)(RunSubagentShellInput {
                workspace_root: prepared.root.clone(),
                command: prepared.command.clone(),
                effect_digest: prepared.effect_digest.clone(),
                timeout_ms: SUBAGENT_SHELL_TIMEOUT_MS,
                signal: signal.clone(),
                binary: self.binary.clone(),
                nonce: None,
                spawner: None,
                spawn_process: None,
            })
            .await?;
            if result.outcome == SubagentShellOutcome::CleanupUnconfirmed || !result.cleanup_confirmed {
                finish_unknown(Arc::clone(&self.journal), prepared.owner.clone()).await;
                terminal = true;
                return Ok(ShellToolExecutionResult { text: model_result(&result), is_error: true });
            }
            let rendered = model_result(&result);
            let succeeded = result.outcome == SubagentShellOutcome::Exited && result.exit_code == Some(0);
            self.journal
                .finish_effect(FinishDurableSubagentEffectV2Input {
                    effect_id: prepared.owner.effect_id.clone(),
                    approval_id: prepared.owner.approval_id.clone(),
                    run_id: prepared.owner.run_id.clone(),
                    chat_id: prepared.owner.chat_id.clone(),
                    state: if succeeded {
                        DurableSubagentEffectStateV2::Completed
                    } else {
                        DurableSubagentEffectStateV2::RemoteError
                    },
                    terminal_digest: terminal_digest(result.outcome.as_str(), &rendered),
                })
                .await?;
            terminal = true;
            if let Some(reason) = signal.abort_reason() {
                return Err(reason);
            }
            Ok(ShellToolExecutionResult { text: rendered, is_error: !succeeded })
        }
        .await;

        let exec_res = match exec_res {
            Ok(result) => Ok(result),
            Err(error) => {
                if dispatch_started {
                    if !terminal {
                        finish_unknown(Arc::clone(&self.journal), prepared.owner.clone()).await;
                    }
                } else {
                    self.cancel_pending(&prepared).await;
                }
                // `if (signal.aborted) throw signal.reason ?? error`.
                Err(signal.abort_reason().unwrap_or(error))
            }
        };
        op_controller.cancel_with_reason("Shell call settled.");
        prepared.admission.release();
        exec_res
    }

    /// `stopped ??= (async () => { ... })()`: every caller awaits the one shutdown, including
    /// the journaled cancellation of unclaimed approvals and every prepare/dispatch in flight.
    pub async fn shutdown(&self) {
        self.stopping
            .get_or_init(|| async {
                {
                    self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).shutting_down = true;
                }
                if let Some(ref rg) = self.run_grant
                    && !self.shares_run_grant
                {
                    rg.revoke();
                }
                self.stop.cancel_with_reason("The subagent run ended.");
                let unclaimed: Vec<PendingShell> = {
                    let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    st.pending.drain().map(|(_, p)| p).collect()
                };
                for prepared in unclaimed {
                    self.cancel_pending(&prepared).await;
                }
                while self.in_flight.load(Ordering::SeqCst) > 0 {
                    let notified = self.in_flight_done.notified();
                    if self.in_flight.load(Ordering::SeqCst) == 0 {
                        break;
                    }
                    notified.await;
                }
            })
            .await;
    }
}
