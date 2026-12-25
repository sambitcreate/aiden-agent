//! Host-side acceptance verify command (1:1 port of `runHostVerifyCommand` in
//! `main/services/subagents/subagent-acceptance-gate.ts`): the same approval ledger, durable
//! effect journal, `(dev, ino)` root pin, Ask / pre-granted run grant / Full admission,
//! cleanup-confirmed fail-closed, and unforgeable redacted `host_gate` JSON as the child shell
//! broker. Implements [`SubagentAcceptanceHostVerifier`] for
//! `evaluate_subagent_acceptance_gate_v2`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_approvals::gate::GateAccess;
use aiden_core::{Clock, SystemClock};
use aiden_json::{Object, Value};
use aiden_subagents::acceptance::{
    BoxFuture, SubagentAcceptanceHostVerifier, SubagentAcceptanceHostVerifyOutcome, SubagentAcceptanceRejectionCode,
    SubagentAcceptanceVerifySpec, acceptance_bounded_redacted_diagnostic, acceptance_verify_json_stdout,
};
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
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::abort::any_cancellation;
use crate::file_mutation::workspace_write::{
    WorkspaceOperationRegistry, WorkspacePermission, WorkspaceRecord, subagent_workspace_revision_v2,
};
use crate::mcp::mutation::SubagentMcpMutationJournalV2;
use crate::shell::broker::{
    RunShellFn, SUBAGENT_SHELL_APPROVAL_WINDOW_MS, ShellApprovalDescriptor, ShellApprovalDetails, ShellClockFn,
    ShellCurrentAuthorityFn, ShellCurrentWorkspaceFn, ShellRequestApprovalFn, ShellUuidFn, ShellValidateWorkspaceFn,
    SubagentShellApprovalDetails, subagent_shell_profile,
};
use crate::shell::runner_io::{
    RunSubagentShellInput, SUBAGENT_SHELL_STREAM_BYTES, SubagentShellOutcome, SubagentShellWorkspaceRoot,
    pin_subagent_shell_workspace_root, run_subagent_shell_production_inert,
};

pub const ACCEPTANCE_VERIFY_TOOL_NAME: &str = "acceptance_verify";
const DIGEST_PREFIX: usize = 12;
const TERMINAL_DOMAIN: &str = "aiden-subagent-acceptance-verify-terminal-v1";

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

fn same_root(left: &SubagentShellWorkspaceRoot, right: &SubagentShellWorkspaceRoot) -> bool {
    left.path == right.path && left.device == right.device && left.inode == right.inode
}

fn allocate_safe_identifier(prefix: &str, allocate: &ShellUuidFn) -> Result<String, String> {
    for _ in 0..16 {
        let candidate = format!("{prefix}-{}", allocate());
        if aiden_subagents::safe_text::is_safe_subagent_identifier(&candidate) {
            return Ok(candidate);
        }
    }
    Err(format!("Unable to allocate safe subagent identifier for prefix {prefix}."))
}

/// Reads a run's active shell run grant, if it has one by now.
pub type ShellRunGrantFn = Arc<dyn Fn() -> Option<Arc<SubagentRunGrantV2>> + Send + Sync>;

/// `SubagentAcceptanceHostShellDependencies`.
pub struct SubagentAcceptanceHostShellDependencies {
    pub workspace: WorkspaceRecord,
    pub parent_permission: Option<WorkspacePermission>,
    pub ledger: Arc<Mutex<SubagentApprovalLedgerV2>>,
    pub journal: Arc<dyn SubagentMcpMutationJournalV2>,
    pub current_authority: ShellCurrentAuthorityFn,
    pub current_workspace: ShellCurrentWorkspaceFn,
    pub validate_workspace: ShellValidateWorkspaceFn,
    pub request_approval: ShellRequestApprovalFn,
    /// The active shell run grant minted for this exact run under `Ask`, read when the command is
    /// about to run (TS `get preGrantedShellRunGrant()`): the helper mints it with its first command.
    pub pre_granted_shell_run_grant: Option<ShellRunGrantFn>,
    pub run_shell: Option<RunShellFn>,
    pub binary: Option<PathBuf>,
    pub registry: Option<Arc<WorkspaceOperationRegistry>>,
    pub platform: Option<String>,
    pub now: Option<ShellClockFn>,
    pub random_uuid: Option<ShellUuidFn>,
}

/// The record's folder has its links resolved; the run's folder may still be named as the person
/// chose it (`/var/…` for `/private/var/…`).
fn same_folder(left: &str, right: &str) -> bool {
    left == right || std::fs::canonicalize(left).is_ok_and(|left| std::fs::canonicalize(right).is_ok_and(|r| r == left))
}

/// The production [`SubagentAcceptanceHostVerifier`] (`hostShell` of `evaluateSubagentAcceptanceGate`).
pub struct SubagentAcceptanceHostShellVerifier {
    deps: SubagentAcceptanceHostShellDependencies,
    now: ShellClockFn,
    allocate: ShellUuidFn,
    registry: Arc<WorkspaceOperationRegistry>,
    run_shell: RunShellFn,
}

impl SubagentAcceptanceHostShellVerifier {
    pub fn new(deps: SubagentAcceptanceHostShellDependencies) -> Self {
        let now: ShellClockFn = deps.now.clone().unwrap_or_else(|| {
            let c = SystemClock::new();
            Arc::new(move || c.now_ms())
        });
        let allocate: ShellUuidFn = deps.random_uuid.clone().unwrap_or_else(|| Arc::new(|| Uuid::new_v4().to_string()));
        let registry = deps.registry.clone().unwrap_or_else(|| Arc::new(WorkspaceOperationRegistry::new()));
        let run_shell: RunShellFn = deps
            .run_shell
            .clone()
            .unwrap_or_else(|| Arc::new(|req| Box::pin(run_subagent_shell_production_inert(req))));
        Self { deps, now, allocate, registry, run_shell }
    }

    fn ledger(&self) -> std::sync::MutexGuard<'_, SubagentApprovalLedgerV2> {
        self.deps.ledger.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn live_authority(&self, authority: &SubagentAuthorityV2) -> Result<SubagentAuthorityV2, String> {
        let current = (self.deps.current_authority)(&authority.run_id);
        match current {
            Some(c) if same_subagent_authority_binding_v2(authority, Some(&c)) && c.expires_at > (self.now)() => Ok(c),
            _ => Err("Subagent acceptance authority expired or was revoked.".to_owned()),
        }
    }

    async fn live_workspace(
        &self,
        authority: &SubagentAuthorityV2,
        workspace_root: &str,
    ) -> Result<WorkspaceRecord, String> {
        let workspace = (self.deps.current_workspace)(authority.workspace_id.clone()).await;
        let Some(ws) = workspace.filter(|ws| {
            ws.permission != WorkspacePermission::Read
                && ws.folder_path.as_deref().is_some_and(|folder| same_folder(folder, workspace_root))
                && subagent_workspace_revision_v2(ws) == authority.workspace_revision
        }) else {
            return Err("Subagent acceptance workspace changed or was revoked.".to_owned());
        };
        (self.deps.validate_workspace)(ws.clone()).await?;
        Ok(ws)
    }

    async fn finish(&self, owner: &DurableSubagentEffectOwnerV2, state: DurableSubagentEffectStateV2, tag: &str) {
        let state_str = match state {
            DurableSubagentEffectStateV2::Completed => "completed",
            DurableSubagentEffectStateV2::RemoteError => "remote_error",
            _ => "unknown",
        };
        self.deps
            .journal
            .finish_effect(FinishDurableSubagentEffectV2Input {
                effect_id: owner.effect_id.clone(),
                approval_id: owner.approval_id.clone(),
                run_id: owner.run_id.clone(),
                chat_id: owner.chat_id.clone(),
                state,
                terminal_digest: fields_digest(TERMINAL_DOMAIN, &[state_str, tag]),
            })
            .await
            .ok();
    }

    async fn cancel_before_dispatch(&self, owner: &DurableSubagentEffectOwnerV2, owner_document_id: &str) {
        self.ledger().deny(&owner.approval_id, owner_document_id);
        self.deps.journal.cancel_effect_before_dispatch(owner.clone(), None).await.ok();
    }

    #[allow(clippy::too_many_arguments)]
    async fn run(
        &self,
        verify: &SubagentAcceptanceVerifySpec,
        authority: &SubagentAuthorityV2,
        child_id: &str,
        child_label: &str,
        workspace_root: &str,
        signal: &CancellationToken,
    ) -> SubagentAcceptanceHostVerifyOutcome {
        let fail = |effect_id: Option<&str>, exit_code: Option<i32>, code, reason: String| {
            SubagentAcceptanceHostVerifyOutcome {
                ok: false,
                effect_id: effect_id.map(str::to_owned),
                exit_code,
                rejection_code: Some(code),
                reason: Some(reason),
                structured_output: None,
            }
        };
        if self.deps.workspace.permission == WorkspacePermission::Read {
            return fail(
                None,
                None,
                SubagentAcceptanceRejectionCode::VerifyApprovalDenied,
                "Workspace permission is none; host verification command cannot run.".to_owned(),
            );
        }
        let admission = self.registry.admit(&authority.workspace_id);
        let adm_tok = admission.token();
        let combined = any_cancellation(&[Some(signal), Some(&adm_tok)]);
        let mut owner: Option<DurableSubagentEffectOwnerV2> = None;
        let mut dispatched = false;

        let result: Result<SubagentAcceptanceHostVerifyOutcome, String> = async {
            if combined.is_cancelled() {
                return Ok(fail(
                    None,
                    None,
                    SubagentAcceptanceRejectionCode::Cancelled,
                    "Host verification was cancelled before start.".to_owned(),
                ));
            }
            let current = self.live_authority(authority)?;
            let workspace = self.live_workspace(authority, workspace_root).await?;
            let folder = workspace.folder_path.clone().unwrap_or_else(|| workspace_root.to_owned());
            let root = pin_subagent_shell_workspace_root(&folder)?;
            let shell = subagent_shell_profile(self.deps.platform.as_deref());
            let tool_call_id = allocate_safe_identifier("accept-verify", &self.allocate)?;
            let window = if current.execution == SubagentExecutionModeV2::Background {
                SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS
            } else {
                SUBAGENT_SHELL_APPROVAL_WINDOW_MS
            };
            let expires_at = current.expires_at.min((self.now)() + window);
            let argument_digest = fields_digest("aiden-subagent-acceptance-verify-arg-v1", &[&verify.command]);
            let root_digest = fields_digest("aiden-subagent-shell-root-v2", &[&root.path, &root.device, &root.inode]);
            let timeout_field = format!("timeout={}", verify.timeout_ms);
            let expires_field = expires_at.to_string();
            let mut effect_fields: Vec<&str> =
                vec![&verify.command, &root.path, &root.device, &root.inode, shell.executable];
            effect_fields.extend(shell.arguments.iter().copied());
            effect_fields.extend([
                timeout_field.as_str(),
                &current.tree_root_id,
                &current.run_id,
                child_id,
                &current.chat_id,
                &current.workspace_id,
                &tool_call_id,
                &expires_field,
            ]);
            let effect_digest = fields_digest("aiden-subagent-acceptance-verify-effect-v1", &effect_fields);
            let authority_digest = subagent_authority_digest_v2(&current);
            let mut ledger_args = Object::new();
            ledger_args.insert("argumentDigest", Value::from(argument_digest.as_str()));
            ledger_args.insert("effectDigest", Value::from(effect_digest.as_str()));
            ledger_args.insert("rootDigest", Value::from(root_digest.as_str()));
            let ledger_input = PrepareSubagentApprovalV2Input {
                tree_root_id: current.tree_root_id.clone(),
                run_id: current.run_id.clone(),
                child_id: child_id.to_owned(),
                chat_id: current.chat_id.clone(),
                workspace_id: current.workspace_id.clone(),
                owner_document_id: current.owner_document_id.clone(),
                tool_call_id: tool_call_id.clone(),
                tool_name: ACCEPTANCE_VERIFY_TOOL_NAME.to_owned(),
                authority_revision: current.authority_revision,
                arguments: Value::Object(ledger_args),
                expires_at,
            };
            let (approval_id, _) = self.ledger().prepare(&ledger_input)?;
            let effect_id = allocate_safe_identifier("effect", &self.allocate)?;
            let o = DurableSubagentEffectOwnerV2 {
                effect_id: effect_id.clone(),
                approval_id: approval_id.clone(),
                run_id: current.run_id.clone(),
                chat_id: current.chat_id.clone(),
            };
            owner = Some(o.clone());
            self.deps
                .journal
                .prepare_effect(PrepareDurableSubagentEffectV2Input {
                    effect_id: effect_id.clone(),
                    approval_id: approval_id.clone(),
                    run_id: current.run_id.clone(),
                    chat_id: current.chat_id.clone(),
                    child_id: child_id.to_owned(),
                    tool_call_id: tool_call_id.clone(),
                    tool_name: ACCEPTANCE_VERIFY_TOOL_NAME.to_owned(),
                    effect_kind: DurableSubagentEffectKindV2::Shell,
                    argument_digest: argument_digest.clone(),
                    effect_digest: effect_digest.clone(),
                    authority_digest,
                    expires_at,
                })
                .await?;

            let is_full = workspace.permission == WorkspacePermission::Full
                && self.deps.parent_permission.unwrap_or(workspace.permission) == WorkspacePermission::Full;
            let approved = if is_full
                || self
                    .deps
                    .pre_granted_shell_run_grant
                    .as_ref()
                    .and_then(|grant| grant())
                    .is_some_and(|grant| grant.valid(&current, GateAccess::Ask))
            {
                true
            } else {
                let worktree = workspace.managed_worktree.as_ref();
                let details = SubagentShellApprovalDetails {
                    kind: "subagent-shell".to_owned(),
                    child_label: child_label.to_owned(),
                    command: verify.command.clone(),
                    initial_cwd: root.path.clone(),
                    shell: shell.display.to_owned(),
                    argument_digest_prefix: argument_digest[..DIGEST_PREFIX].to_owned(),
                    root_digest_prefix: root_digest[..DIGEST_PREFIX].to_owned(),
                    effect_digest_prefix: effect_digest[..DIGEST_PREFIX].to_owned(),
                    timeout_ms: u32::try_from(verify.timeout_ms).unwrap_or(u32::MAX),
                    stdout_limit_bytes: SUBAGENT_SHELL_STREAM_BYTES,
                    stderr_limit_bytes: SUBAGENT_SHELL_STREAM_BYTES,
                    workspace_label: workspace.name.clone(),
                    is_managed_worktree: worktree.is_some(),
                    worktree_label: worktree.map(|wt| wt.branch.clone()),
                    environment_profile: "minimal-private-0700-v1".to_owned(),
                    os_sandboxed: false,
                    rollback_available: false,
                    output_sent_to_model: true,
                    arbitrary_network_available: true,
                    detached_processes_may_survive: true,
                };
                (self.deps.request_approval)(
                    ShellApprovalDescriptor {
                        stream_id: current.generation_id.clone(),
                        tool_call_id: tool_call_id.clone(),
                        tool_name: ACCEPTANCE_VERIFY_TOOL_NAME.to_owned(),
                        summary: format!("Run acceptance verification command for {child_label}"),
                        details: ShellApprovalDetails::Exact(details),
                    },
                    combined.clone(),
                    current.owner_document_id.clone(),
                )
                .await?
            };

            if !approved || combined.is_cancelled() {
                self.cancel_before_dispatch(&o, &current.owner_document_id).await;
                let cancelled = combined.is_cancelled();
                return Ok(fail(
                    Some(&o.effect_id),
                    None,
                    if cancelled {
                        SubagentAcceptanceRejectionCode::Cancelled
                    } else {
                        SubagentAcceptanceRejectionCode::VerifyApprovalDenied
                    },
                    if cancelled {
                        "Host verification was cancelled before dispatch."
                    } else {
                        "Human approval for the host verification command was denied."
                    }
                    .to_owned(),
                ));
            }

            // Re-validate authority, workspace, and the (dev, ino) pin immediately before dispatch.
            let dispatch_authority = self.live_authority(authority)?;
            self.live_workspace(authority, workspace_root).await?;
            let dispatch_root = pin_subagent_shell_workspace_root(&folder)?;
            if !same_root(&root, &dispatch_root) {
                self.cancel_before_dispatch(&o, &current.owner_document_id).await;
                return Ok(fail(
                    Some(&o.effect_id),
                    None,
                    SubagentAcceptanceRejectionCode::VerifyFailed,
                    "Pinned verification workspace root changed before dispatch.".to_owned(),
                ));
            }
            let authorized =
                self.ledger().authorize(&o.approval_id, &dispatch_authority.owner_document_id, &ledger_input);
            if !authorized {
                self.cancel_before_dispatch(&o, &current.owner_document_id).await;
                return Ok(fail(
                    Some(&o.effect_id),
                    None,
                    SubagentAcceptanceRejectionCode::VerifyApprovalDenied,
                    "Host verification approval binding expired or mismatched before authorization.".to_owned(),
                ));
            }
            self.deps.journal.authorize_effect(o.clone()).await?;
            let consumed = self.ledger().consume(&o.approval_id, &ledger_input);
            if !consumed {
                self.deps.journal.cancel_effect_before_dispatch(o.clone(), None).await.ok();
                return Ok(fail(
                    Some(&o.effect_id),
                    None,
                    SubagentAcceptanceRejectionCode::VerifyApprovalDenied,
                    "Host verification approval binding could not be consumed.".to_owned(),
                ));
            }
            self.deps.journal.mark_effect_dispatch_started(o.clone()).await?;
            dispatched = true;

            let shell_result = (self.run_shell)(RunSubagentShellInput {
                workspace_root: dispatch_root,
                command: verify.command.clone(),
                effect_digest,
                timeout_ms: u32::try_from(verify.timeout_ms).unwrap_or(u32::MAX),
                signal: combined.clone(),
                binary: self.deps.binary.clone(),
                nonce: None,
                spawner: None,
                spawn_process: None,
            })
            .await?;
            let exit_code = shell_result.exit_code.and_then(|c| i32::try_from(c).ok());

            if shell_result.outcome == SubagentShellOutcome::CleanupUnconfirmed || !shell_result.cleanup_confirmed {
                self.finish(&o, DurableSubagentEffectStateV2::Unknown, shell_result.outcome.as_str()).await;
                return Ok(fail(
                    Some(&o.effect_id),
                    exit_code,
                    SubagentAcceptanceRejectionCode::VerifyCleanupUnconfirmed,
                    "Host verification process cleanup could not be confirmed; acceptance rejected fail-closed."
                        .to_owned(),
                ));
            }
            if shell_result.outcome == SubagentShellOutcome::Cancelled || combined.is_cancelled() {
                self.finish(&o, DurableSubagentEffectStateV2::Unknown, "cancelled").await;
                return Ok(fail(
                    Some(&o.effect_id),
                    None,
                    SubagentAcceptanceRejectionCode::Cancelled,
                    "Host verification was cancelled.".to_owned(),
                ));
            }
            if shell_result.outcome == SubagentShellOutcome::TimedOut {
                self.finish(&o, DurableSubagentEffectStateV2::RemoteError, "timed_out").await;
                return Ok(fail(
                    Some(&o.effect_id),
                    None,
                    SubagentAcceptanceRejectionCode::VerifyTimeout,
                    format!("Host verification command timed out after {} ms.", verify.timeout_ms),
                ));
            }
            if shell_result.outcome != SubagentShellOutcome::Exited || shell_result.exit_code != Some(0) {
                let source = if shell_result.stderr.trim().is_empty() {
                    shell_result.stdout.trim()
                } else {
                    shell_result.stderr.trim()
                };
                let diag = if source.is_empty() {
                    String::new()
                } else {
                    acceptance_bounded_redacted_diagnostic(source, 1_500)
                };
                let code_str = shell_result.exit_code.map_or_else(|| "-1".to_owned(), |c| c.to_string());
                self.finish(
                    &o,
                    DurableSubagentEffectStateV2::RemoteError,
                    &format!("{}:{code_str}", shell_result.outcome.as_str()),
                )
                .await;
                let exit_text = shell_result.exit_code.map_or_else(|| "unknown".to_owned(), |c| c.to_string());
                let head =
                    format!("Host verification command failed ({}, exit {exit_text})", shell_result.outcome.as_str());
                return Ok(fail(
                    Some(&o.effect_id),
                    exit_code,
                    SubagentAcceptanceRejectionCode::VerifyFailed,
                    if diag.is_empty() { format!("{head}.") } else { format!("{head}: {diag}") },
                ));
            }

            if verify.output.as_deref() == Some("json") {
                let background = authority.execution == SubagentExecutionModeV2::Background;
                return match acceptance_verify_json_stdout(&shell_result.stdout, verify, background) {
                    Err((tag, reason)) => {
                        self.finish(&o, DurableSubagentEffectStateV2::RemoteError, tag).await;
                        Ok(fail(
                            Some(&o.effect_id),
                            Some(0),
                            SubagentAcceptanceRejectionCode::VerifyOutputInvalid,
                            reason,
                        ))
                    }
                    Ok(redacted) => {
                        self.deps
                            .journal
                            .finish_effect(FinishDurableSubagentEffectV2Input {
                                effect_id: o.effect_id.clone(),
                                approval_id: o.approval_id.clone(),
                                run_id: o.run_id.clone(),
                                chat_id: o.chat_id.clone(),
                                state: DurableSubagentEffectStateV2::Completed,
                                terminal_digest: fields_digest(TERMINAL_DOMAIN, &["completed", "json_valid"]),
                            })
                            .await?;
                        Ok(SubagentAcceptanceHostVerifyOutcome {
                            ok: true,
                            effect_id: Some(o.effect_id.clone()),
                            exit_code: Some(0),
                            rejection_code: None,
                            reason: None,
                            structured_output: Some(redacted),
                        })
                    }
                };
            }
            self.deps
                .journal
                .finish_effect(FinishDurableSubagentEffectV2Input {
                    effect_id: o.effect_id.clone(),
                    approval_id: o.approval_id.clone(),
                    run_id: o.run_id.clone(),
                    chat_id: o.chat_id.clone(),
                    state: DurableSubagentEffectStateV2::Completed,
                    terminal_digest: fields_digest(TERMINAL_DOMAIN, &["completed", "0"]),
                })
                .await?;
            Ok(SubagentAcceptanceHostVerifyOutcome {
                ok: true,
                effect_id: Some(o.effect_id.clone()),
                exit_code: Some(0),
                ..SubagentAcceptanceHostVerifyOutcome::default()
            })
        }
        .await;

        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => {
                if let Some(ref o) = owner {
                    if dispatched {
                        self.finish(o, DurableSubagentEffectStateV2::Unknown, "error").await;
                    } else {
                        self.cancel_before_dispatch(o, &authority.owner_document_id).await;
                    }
                }
                fail(
                    owner.as_ref().map(|o| o.effect_id.as_str()),
                    None,
                    if combined.is_cancelled() {
                        SubagentAcceptanceRejectionCode::Cancelled
                    } else {
                        SubagentAcceptanceRejectionCode::VerifyFailed
                    },
                    acceptance_bounded_redacted_diagnostic(&error, 400),
                )
            }
        };
        admission.release();
        outcome
    }
}

impl SubagentAcceptanceHostVerifier for SubagentAcceptanceHostShellVerifier {
    fn run_verify<'a>(
        &'a self,
        verify: &'a SubagentAcceptanceVerifySpec,
        authority: &'a SubagentAuthorityV2,
        child_id: &'a str,
        child_label: &'a str,
        workspace_root: &'a str,
        signal: &'a CancellationToken,
    ) -> BoxFuture<'a, SubagentAcceptanceHostVerifyOutcome> {
        Box::pin(self.run(verify, authority, child_id, child_label, workspace_root, signal))
    }
}
