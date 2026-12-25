//! port-of: main/services/subagents/subagent-acceptance.test.ts
//!
//! The host-shell cases of the TS file: they drive `evaluate_subagent_acceptance_gate_v2` with the
//! production `SubagentAcceptanceHostShellVerifier` (`runHostVerifyCommand`), the real approval
//! ledger, and the TS harness's journal, approval prompt and `runShell` boundary
//! (`makeHostShell`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::gate::GateAccess;
use aiden_core::{Clock, SystemClock};
use aiden_subagent_tools::file_mutation::workspace_write::{
    WorkspacePermission, WorkspaceRecord, subagent_workspace_revision_v2,
};
use aiden_subagent_tools::mcp::mutation::SubagentMcpMutationJournalV2;
use aiden_subagent_tools::shell::acceptance_verify::{
    ShellRunGrantFn, SubagentAcceptanceHostShellDependencies, SubagentAcceptanceHostShellVerifier,
};
use aiden_subagent_tools::shell::broker::{RunShellFn, ShellApprovalDetails};
use aiden_subagent_tools::shell::runner_io::{SubagentShellOutcome, SubagentShellResult};
use aiden_subagents::acceptance::{
    EvaluateSubagentAcceptanceInput, EvaluateSubagentAcceptanceOutcome, ParseSubagentAcceptanceOptions,
    ResolveAcceptancePolicyInput, ResolvedSubagentAcceptancePolicy, evaluate_subagent_acceptance_gate_v2,
    parse_subagent_acceptance_input, resolve_subagent_acceptance_policy,
};
use aiden_subagents::approval_v2::{SubagentApprovalLedgerV2, SubagentRunGrantV2};
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::contracts::{SubagentTaskResult, SubagentTaskStatus};
use aiden_subagents::effect_v2::{
    DurableSubagentEffectOwnerV2, FinishDurableSubagentEffectV2Input, McpToolCallNotSentError,
    PrepareDurableSubagentEffectV2Input,
};
use aiden_subagents::wire::{SubagentAcceptanceStatus, SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole};
use async_trait::async_trait;
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn now_ms() -> i64 {
    SystemClock::new().now_ms()
}

fn make_workspace(root: &str, permission: WorkspacePermission) -> WorkspaceRecord {
    WorkspaceRecord {
        id: "ws-acc".to_owned(),
        name: "Acceptance WS".to_owned(),
        folder_path: Some(root.to_owned()),
        permission,
        managed_worktree: None,
        updated_at: 1_000,
    }
}

fn make_authority(
    workspace: &WorkspaceRecord,
    run_id: &str,
    execution: SubagentExecutionModeV2,
) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-acc-1".to_owned(),
        tree_root_id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-acc-1".to_owned(),
        chat_id: "chat-acc".to_owned(),
        workspace_id: workspace.id.clone(),
        workspace_revision: subagent_workspace_revision_v2(workspace),
        owner_document_id: "doc-acc-1".to_owned(),
        provider_fingerprint: "prov-fp-1".to_owned(),
        model_fingerprint: "model-fp-1".to_owned(),
        context_revision: "ctx-rev-1".to_owned(),
        execution,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "low".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: true,
            shell: true,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 60_000,
            max_turns: 24,
            max_tool_calls: 32,
            max_output_chars: 32_000,
            max_tokens: 128_000,
            max_launches: 8,
            max_depth: 2,
            max_active: 2,
            max_queued: 8,
            max_network_operations: 4,
        },
        expires_at: now_ms() + 60_000,
    })
    .expect("authority")
}

fn make_child_result(summary: Option<&str>) -> SubagentTaskResult {
    SubagentTaskResult {
        role: SubagentRole::Implementer,
        label: "Edit feature".to_owned(),
        status: SubagentTaskStatus::Completed,
        summary: summary.unwrap_or("Implemented feature\nACCEPTANCE: passed").to_owned(),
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

#[derive(Default)]
struct Journal {
    finishes: Mutex<Vec<(String, String)>>,
}

#[async_trait]
impl SubagentMcpMutationJournalV2 for Journal {
    async fn prepare_effect(&self, _: PrepareDurableSubagentEffectV2Input) -> Result<(), String> {
        Ok(())
    }
    async fn authorize_effect(&self, _: DurableSubagentEffectOwnerV2) -> Result<(), String> {
        Ok(())
    }
    async fn mark_effect_dispatch_started(&self, _: DurableSubagentEffectOwnerV2) -> Result<(), String> {
        Ok(())
    }
    async fn cancel_effect_before_dispatch(
        &self,
        _: DurableSubagentEffectOwnerV2,
        _: Option<&McpToolCallNotSentError>,
    ) -> Result<(), String> {
        Ok(())
    }
    async fn finish_effect(&self, input: FinishDurableSubagentEffectV2Input) -> Result<(), String> {
        let state = serde_json::to_value(input.state).unwrap().as_str().unwrap().to_owned();
        self.finishes.lock().unwrap().push((state, input.effect_id));
        Ok(())
    }
}

/// `makeHostShell`: the verifier plus its recorded approval requests and effect finishes.
struct HostShell {
    verifier: Arc<SubagentAcceptanceHostShellVerifier>,
    approval_requests: Arc<Mutex<Vec<(String, Option<String>)>>>,
    journal: Arc<Journal>,
}

impl HostShell {
    fn approvals(&self) -> usize {
        self.approval_requests.lock().unwrap().len()
    }
    fn last_finish_state(&self) -> Option<String> {
        self.journal.finishes.lock().unwrap().last().map(|(s, _)| s.clone())
    }
}

fn make_host_shell(
    workspace: &WorkspaceRecord,
    authority: &SubagentAuthorityV2,
    approve_shell: bool,
    pre_granted: Option<Arc<SubagentRunGrantV2>>,
    run_shell: RunShellFn,
) -> HostShell {
    let approval_requests: Arc<Mutex<Vec<(String, Option<String>)>>> = Arc::default();
    let journal = Arc::new(Journal::default());
    let auth = authority.clone();
    let ws = workspace.clone();
    let requests = Arc::clone(&approval_requests);
    let verifier = SubagentAcceptanceHostShellVerifier::new(SubagentAcceptanceHostShellDependencies {
        workspace: workspace.clone(),
        parent_permission: Some(workspace.permission),
        ledger: Arc::new(Mutex::new(SubagentApprovalLedgerV2::new())),
        journal: journal.clone(),
        current_authority: Arc::new(move |run_id| (run_id == auth.run_id).then(|| auth.clone())),
        current_workspace: Arc::new(move |id| {
            let ws = ws.clone();
            Box::pin(async move { (id == ws.id).then_some(ws) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        request_approval: Arc::new(move |descriptor, _, _| {
            let command = match descriptor.details {
                ShellApprovalDetails::Exact(ref d) => Some(d.command.clone()),
                ShellApprovalDetails::RunGrant(_) => None,
            };
            requests.lock().unwrap().push((descriptor.tool_name.clone(), command));
            Box::pin(async move { Ok(approve_shell) })
        }),
        pre_granted_shell_run_grant: pre_granted
            .map(|grant| -> ShellRunGrantFn { Arc::new(move || Some(Arc::clone(&grant))) }),
        run_shell: Some(run_shell),
        binary: None,
        registry: None,
        platform: None,
        now: None,
        random_uuid: None,
    });
    HostShell { verifier: Arc::new(verifier), approval_requests, journal }
}

fn shell_result(stdout: String, cleanup_confirmed: bool) -> RunShellFn {
    Arc::new(move |_| {
        let stdout = stdout.clone();
        Box::pin(async move {
            Ok(SubagentShellResult {
                outcome: SubagentShellOutcome::Exited,
                exit_code: Some(0),
                signal: None,
                cleanup_confirmed,
                stdout,
                stderr: String::new(),
            })
        })
    })
}

async fn evaluate(
    policy: &ResolvedSubagentAcceptancePolicy,
    authority: &SubagentAuthorityV2,
    child_id: &str,
    child_result: SubagentTaskResult,
    root: &str,
    host: &HostShell,
) -> EvaluateSubagentAcceptanceOutcome {
    evaluate_subagent_acceptance_gate_v2(EvaluateSubagentAcceptanceInput {
        policy: policy.clone(),
        authority: authority.clone(),
        child_id: child_id.to_owned(),
        child_label: "Edit".to_owned(),
        original_task: "Edit file".to_owned(),
        child_result,
        workspace_root: root.to_owned(),
        thinking_level: "low".to_owned(),
        worktree_summary: None,
        lsp_blocker_count: None,
        lsp_blockers: None,
        signal: CancellationToken::new(),
        host_verifier: Some(host.verifier.clone()),
        run_reviewer: None,
        run_watchdog_boundary: None,
        on_milestone: None,
        on_acceptance_status: None,
        on_watchdog_status: None,
        record_acceptance: None,
        enabled: true,
        shell_enabled: true,
        lsp_prepass_enabled: true,
        now: Arc::new(now_ms),
        random_uuid: Arc::new(|| uuid::Uuid::new_v4().to_string()),
    })
    .await
}

/// ts: host verify gate enforces Ask approval, preGrantedShellRunGrant, cleanupConfirmed fail-closed, and unforgeable redacted host_gate JSON
#[tokio::test]
async fn host_verify_gate_enforces_ask_approval_pre_granted_grant_cleanup_and_redacted_host_gate_json() {
    let dir = tempfile::tempdir().unwrap();
    let ws_dir = std::fs::canonicalize(dir.path()).unwrap().to_string_lossy().into_owned();
    let json_gate = parse_subagent_acceptance_input(
        None,
        Some(&json!({
            "command": "node verify.mjs",
            "timeoutMs": 5_000,
            "output": "json",
            "schema": {
                "type": "object",
                "required": ["ok", "token"],
                "additionalProperties": false,
                "properties": {
                    "ok": { "type": "boolean" },
                    "token": { "type": "string" }
                }
            }
        })),
        Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
    )
    .unwrap();
    assert!(json_gate.is_some());
    let policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Foreground,
        workspace_write: true,
        shell: true,
        spec: json_gate.as_ref(),
        enabled: true,
    });

    // 1. Ask mode: declined approval fails closed without running command.
    let ask_ws = make_workspace(&ws_dir, WorkspacePermission::Ask);
    let ask_auth = make_authority(&ask_ws, "run-ask-deny", SubagentExecutionModeV2::Foreground);
    let ran = Arc::new(AtomicBool::new(false));
    let ran_c = Arc::clone(&ran);
    let declined_shell = make_host_shell(
        &ask_ws,
        &ask_auth,
        false,
        None,
        Arc::new(move |_| {
            ran_c.store(true, Ordering::SeqCst);
            Box::pin(async {
                Ok(SubagentShellResult {
                    outcome: SubagentShellOutcome::Exited,
                    exit_code: Some(0),
                    signal: None,
                    cleanup_confirmed: true,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })
        }),
    );
    let declined = evaluate(
        &policy,
        &ask_auth,
        "child-1",
        make_child_result(Some("ACCEPTANCE: passed\n{\"ok\":true,\"token\":\"fake\"}")),
        &ws_dir,
        &declined_shell,
    )
    .await;
    assert_eq!(declined.status, SubagentAcceptanceStatus::Rejected);
    assert_eq!(declined.result.status, SubagentTaskStatus::Failed);
    assert!(!ran.load(Ordering::SeqCst));
    assert_eq!(declined_shell.approvals(), 1);

    // 2. Ask mode with approved shell grant: validates JSON, redacts secret, marks host_gate provenance.
    let allow_auth = make_authority(&ask_ws, "run-ask-allow", SubagentExecutionModeV2::Foreground);
    let approved_shell = make_host_shell(
        &ask_ws,
        &allow_auth,
        true,
        None,
        shell_result(json!({ "ok": true, "token": "sk-proj-1234567890abcdefghijklmnopqrstuvwxyz" }).to_string(), true),
    );
    let approved =
        evaluate(&policy, &allow_auth, "child-2", make_child_result(Some("Child prose")), &ws_dir, &approved_shell)
            .await;
    assert_eq!(approved.status, SubagentAcceptanceStatus::Accepted);
    assert_eq!(approved.result.status, SubagentTaskStatus::Completed);
    assert_eq!(approved.result.structured_output_source.as_deref(), Some("host_gate"));
    assert_eq!(approved.result.structured_output_status.as_deref(), Some("valid"));
    assert_eq!(approved.result.structured_output, Some(json!({ "ok": true, "token": "[REDACTED CREDENTIAL]" })));
    assert_eq!(approved_shell.approvals(), 1);
    assert_eq!(approved_shell.last_finish_state().as_deref(), Some("completed"));

    // 3. Ask mode with preGrantedShellRunGrant skips duplicate prompt.
    let pre_auth = make_authority(&ask_ws, "run-pregranted", SubagentExecutionModeV2::Foreground);
    let pre_grant = SubagentRunGrantV2::new(&pre_auth, GateAccess::Ask, None);
    assert!(pre_grant.ensure(&pre_auth, GateAccess::Ask, || async { Ok(true) }).await);
    let pre_granted_shell = make_host_shell(
        &ask_ws,
        &pre_auth,
        false,
        Some(Arc::new(pre_grant)),
        shell_result(json!({ "ok": true, "token": "clean" }).to_string(), true),
    );
    let pre_granted =
        evaluate(&policy, &pre_auth, "child-3", make_child_result(Some("Child prose")), &ws_dir, &pre_granted_shell)
            .await;
    assert_eq!(pre_granted.status, SubagentAcceptanceStatus::Accepted);
    assert_eq!(pre_granted_shell.approvals(), 0);

    // 4. cleanupConfirmed === false fails closed and journals effect as "unknown".
    let full_ws = make_workspace(&ws_dir, WorkspacePermission::Full);
    let unc_auth = make_authority(&full_ws, "run-unconfirmed", SubagentExecutionModeV2::Foreground);
    let unconfirmed_shell = make_host_shell(
        &full_ws,
        &unc_auth,
        false,
        None,
        shell_result(json!({ "ok": true, "token": "clean" }).to_string(), false),
    );
    let unconfirmed =
        evaluate(&policy, &unc_auth, "child-4", make_child_result(None), &ws_dir, &unconfirmed_shell).await;
    assert_eq!(unconfirmed.status, SubagentAcceptanceStatus::Rejected);
    assert_eq!(unconfirmed.result.status, SubagentTaskStatus::Failed);
    assert_eq!(unconfirmed_shell.last_finish_state().as_deref(), Some("unknown"));

    // 5. Stdout exceeding 64 KiB is rejected before JSON.parse.
    let big_auth = make_authority(&full_ws, "run-oversized", SubagentExecutionModeV2::Foreground);
    let oversized_shell = make_host_shell(
        &full_ws,
        &big_auth,
        false,
        None,
        shell_result(json!({ "ok": true, "token": "x".repeat(70_000) }).to_string(), true),
    );
    let oversized = evaluate(&policy, &big_auth, "child-5", make_child_result(None), &ws_dir, &oversized_shell).await;
    assert_eq!(oversized.status, SubagentAcceptanceStatus::Rejected);
    assert_eq!(oversized.result.structured_output, None);
}

/// The background runtime's `runChild` in this test: the child settles with
/// `make_child_result`, then `run_background_acceptance_gate` runs before the run completes
/// (and before any worktree finalize, which `WorktreeFinalizingDriver` does after `start_child`).
struct AcceptanceGatedDriver {
    coordinator:
        std::sync::OnceLock<std::sync::Weak<aiden_subagents::background_runtime::BackgroundSubagentCoordinatorV2>>,
    deps: aiden_subagents::supervisor::SupervisorAcceptanceDependencies,
    authority: SubagentAuthorityV2,
    request: aiden_subagents::contracts::SubagentTaskRequest,
    workspace_root: String,
}

impl aiden_subagents::background_runtime::BackgroundChildDriver for AcceptanceGatedDriver {
    fn create_child(&self, _run: &aiden_subagents::run_store_v2::BackgroundSubagentRunV2) -> Result<(), String> {
        Ok(())
    }
    fn start_child<'a>(
        &'a self,
        run: aiden_subagents::run_store_v2::BackgroundSubagentRunV2,
        _full_task: String,
        _safe_boundary: Arc<dyn Fn() -> aiden_subagents::background_runtime::BoxFuture<'static, ()> + Send + Sync>,
    ) -> aiden_subagents::background_runtime::BoxFuture<
        'a,
        Result<aiden_subagents::background_runtime::BackgroundChildCompletion, String>,
    > {
        Box::pin(async move {
            let coordinator = self.coordinator.get().and_then(std::sync::Weak::upgrade).expect("coordinator");
            let identity = aiden_subagents::supervisor::SubagentRunIdentity {
                run_id: run.snapshot.run_id.clone(),
                group_id: run.snapshot.group_id.clone(),
                child_id: run.snapshot.child_id.clone(),
            };
            let gated = aiden_subagent_tools::background::acceptance::run_background_acceptance_gate(
                coordinator,
                self.deps.clone(),
                &identity,
                &self.request,
                &self.authority,
                make_child_result(None),
                self.workspace_root.clone(),
                CancellationToken::new(),
            )
            .await;
            // TS runtime-core `outcomeFromTaskResult(gated)`.
            Ok(aiden_subagents::background_runtime::background_outcome_from_task_result(&gated))
        })
    }
    fn deliver_steer(&self, _run_id: &str, _instruction: &str) {}
    fn stop_child(&self, _run_id: &str, _reason: &str) {}
}

struct DirCheckingReviewer {
    saw_dir_alive: Arc<AtomicBool>,
}

impl aiden_subagents::acceptance::SubagentAcceptanceReviewerRunnerV2 for DirCheckingReviewer {
    fn run<'a>(
        &'a self,
        input: aiden_subagents::acceptance::SubagentAcceptanceReviewerDispatchInput,
    ) -> aiden_subagents::background_runtime::BoxFuture<'a, Result<SubagentTaskResult, String>> {
        self.saw_dir_alive.store(std::path::Path::new(&input.workspace_root).exists(), Ordering::SeqCst);
        Box::pin(async {
            let mut review = make_child_result(Some("Verified"));
            review.role = SubagentRole::Reviewer;
            review.structured_output_status = Some("valid".to_owned());
            review.structured_output = Some(json!({ "verdict": "approve", "summary": "Verified", "blockers": [] }));
            Ok(review)
        })
    }
}

fn make_background_snapshot(authority: &SubagentAuthorityV2) -> aiden_subagents::wire::SubagentRunSnapshotV2 {
    use aiden_subagents::wire::{SubagentRunSnapshotV2, SubagentRunStateV2};
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: authority.run_id.clone(),
        group_id: "group-bg-1".to_owned(),
        generation_id: authority.generation_id.clone(),
        child_id: format!("child-{}", authority.run_id),
        chat_id: authority.chat_id.clone(),
        workspace_id: authority.workspace_id.clone(),
        revision: 1,
        role: SubagentRole::Implementer,
        label: "Background gated edit".to_owned(),
        task_preview: "Implement gated edit".to_owned(),
        state: SubagentRunStateV2::Queued,
        activity: Some("Queued".to_owned()),
        started_at: now_ms(),
        updated_at: now_ms(),
        finished_at: None,
        model_id: "gpt-4.1-mini".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 0,
        tools: 0,
        tokens: 0,
        milestones: Some(Vec::new()),
        projection_notices: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        parent_run_id: None,
        retry_of_run_id: None,
        depth: authority.depth,
        execution: authority.execution,
        context: authority.context,
        authority_revision: authority.authority_revision,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

/// ts: background runtime runs acceptance before worktree finalize and retry fails closed when acceptance spec is absent after restart
#[tokio::test]
async fn background_runtime_runs_acceptance_before_worktree_finalize_and_retry_fails_closed_after_restart() {
    use aiden_subagent_tools::background::launch::LiveSubagentWorkspace;
    use aiden_subagent_tools::background::retry_resume::{
        BackgroundRetryChatRecord, BackgroundRetryResumeDependencies, BackgroundRunScope,
        create_background_retry_resume_adapter,
    };
    use aiden_subagents::background_runtime::{
        AcceptBackgroundRunInput, BackgroundLifecycleHooks, BackgroundManifestMetadata,
        BackgroundSubagentCoordinatorV2, BackgroundSubagentLifecycleV2, MemoryBackgroundSubagentStore,
        build_subagent_notice_payload,
    };
    use aiden_subagents::wire::{SubagentMilestoneKind, SubagentRunStateV2};

    let ws_tmp = tempfile::tempdir().unwrap();
    let ws_dir = std::fs::canonicalize(ws_tmp.path()).unwrap().to_string_lossy().into_owned();
    let ws = make_workspace(&ws_dir, WorkspacePermission::Full);

    let raw_gate = json!({
        "mode": "verified",
        "verify": { "command": "echo ok", "timeoutMs": 5_000 },
        "reviewRequired": true,
    });
    let gate_spec = parse_subagent_acceptance_input(
        Some(&raw_gate),
        None,
        Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
    )
    .unwrap();
    assert!(gate_spec.is_some());
    let policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: true,
        spec: gate_spec.as_ref(),
        enabled: true,
    });

    let authority = make_authority(&ws, "run-bg-acc-1", SubagentExecutionModeV2::Background);
    let host = make_host_shell(&ws, &authority, true, None, shell_result("ok\n".to_owned(), true));

    let reviewer_saw_dir_alive = Arc::new(AtomicBool::new(false));
    let saved_records: Arc<Mutex<Vec<(String, SubagentAcceptanceStatus)>>> = Arc::default();
    let records = Arc::clone(&saved_records);
    let deps = aiden_subagents::supervisor::SupervisorAcceptanceDependencies {
        host_verifier: Some(host.verifier.clone()),
        run_reviewer: Some(Arc::new(DirCheckingReviewer { saw_dir_alive: Arc::clone(&reviewer_saw_dir_alive) })),
        record_acceptance: Some(Arc::new(move |record| {
            records.lock().unwrap().push((record.run_id.clone(), record.status));
            Box::pin(async {})
        })),
        shell_enabled: true,
        ..Default::default()
    };
    let request = aiden_subagents::contracts::SubagentTaskRequest {
        previous_run_id: None,
        role: SubagentRole::Implementer,
        label: "Background gated edit".to_owned(),
        task: "Implement gated edit".to_owned(),
        max_turns: None,
        capabilities: None,
        model: None,
        effort: None,
        worktree: None,
        output_schema: None,
        acceptance: Some(raw_gate.clone()),
        agent: None,
    };

    let lifecycle = Arc::new(BackgroundSubagentLifecycleV2::new(
        Arc::new(MemoryBackgroundSubagentStore::new()),
        BackgroundLifecycleHooks::default(),
        None,
    ));
    let driver = Arc::new(AcceptanceGatedDriver {
        coordinator: std::sync::OnceLock::new(),
        deps,
        authority: authority.clone(),
        request,
        workspace_root: ws_dir.clone(),
    });
    let coordinator = Arc::new(BackgroundSubagentCoordinatorV2::new(Arc::clone(&lifecycle), driver.clone()));
    driver.coordinator.set(Arc::downgrade(&coordinator)).ok();

    let receipt = coordinator
        .launch_with_manifest(
            AcceptBackgroundRunInput {
                authority: authority.clone(),
                snapshot: make_background_snapshot(&authority),
                task: "Implement gated edit".to_owned(),
                group_id: Some("group-bg-1".to_owned()),
                resumed_from_run_id: None,
            },
            BackgroundManifestMetadata {
                acceptance_policy_digest: Some(policy.policy_digest.clone()),
                ..BackgroundManifestMetadata::default()
            },
        )
        .await;
    assert!(receipt.is_ok(), "{receipt:?}");
    assert!(coordinator.wait_for_idle(10_000).await, "background run settles");

    let run = lifecycle.get("run-bg-acc-1").await.unwrap().expect("run");
    assert!(reviewer_saw_dir_alive.load(Ordering::SeqCst));
    assert_eq!(run.snapshot.state, SubagentRunStateV2::Completed);
    assert_eq!(run.snapshot.acceptance_status, Some(SubagentAcceptanceStatus::Accepted));
    assert!(run.snapshot.milestones.as_deref().unwrap_or_default().contains(&SubagentMilestoneKind::Verifying));
    assert_eq!(saved_records.lock().unwrap().last().map(|(_, s)| *s), Some(SubagentAcceptanceStatus::Accepted));
    assert_eq!(run.manifest.acceptance_policy_digest.as_deref(), Some(policy.policy_digest.as_str()));

    let notice = build_subagent_notice_payload("chat-acc", "group-bg-1", std::slice::from_ref(&run), &[], false);
    assert!(notice.text.contains("Acceptance: accepted."), "{}", notice.text);

    // Retry after restart (the acceptance spec is no longer in memory) fails closed.
    let live_ws = LiveSubagentWorkspace {
        id: ws.id.clone(),
        name: ws.name.clone(),
        folder_path: Some(ws_dir.clone()),
        permission: "full".to_owned(),
        managed_worktree: None,
        created_at: 1_000,
        updated_at: 1_000,
    };
    let adapter = create_background_retry_resume_adapter(BackgroundRetryResumeDependencies {
        get_chat: Arc::new(|_| {
            Box::pin(async {
                Some(BackgroundRetryChatRecord {
                    id: "chat-acc".to_owned(),
                    workspace_id: Some("ws-acc".to_owned()),
                    provider_id: Some("openai".to_owned()),
                    model: Some("gpt-4.1-mini".to_owned()),
                    ..Default::default()
                })
            })
        }),
        get_workspace: Arc::new(move |_| {
            let ws = live_ws.clone();
            Box::pin(async move { Some(ws) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|_| Box::pin(async { Ok(retry_runtime()) })),
        read_prior_transcript: None,
        worktree_manager: None,
        launch: Arc::new(|_| Box::pin(async { panic!("should not launch") })),
        file_mutator_binary: None,
        shell_binary: None,
        store_is_v2: true,
        write_enabled: None,
        shell_enabled: None,
        worktree_enabled: None,
        structured_output_enabled: Arc::new(|| true),
        acceptance_gates_enabled: Arc::new(|| true),
        resolve_output_schema: None,
        resolve_acceptance_spec: Some(Arc::new(|_, _| None)),
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: None,
        now: Arc::new(now_ms),
        random_uuid: Arc::new(|| uuid::Uuid::new_v4().to_string()),
    });
    let retry =
        adapter.retry(&BackgroundRunScope { chat_id: "chat-acc".to_owned(), workspace_id: ws.id.clone() }, &run).await;
    let error = retry.expect_err("retry fails closed");
    assert!(error.to_lowercase().contains("acceptance gate specification is no longer available"), "{error}");
    coordinator.shutdown().await.unwrap();
}

fn retry_runtime() -> aiden_subagent_tools::background::launch::ResolvedSubagentModelRuntime {
    use aiden_subagent_tools::background::launch::{
        ResolvedSubagentModel, ResolvedSubagentModelRuntime, ResolvedSubagentProvider,
    };
    ResolvedSubagentModelRuntime {
        provider: ResolvedSubagentProvider {
            id: "openai".to_owned(),
            kind: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
            needs_key: true,
            deployment: None,
            is_builtin: true,
        },
        model: ResolvedSubagentModel {
            provider: "openai".to_owned(),
            id: "gpt-4.1-mini".to_owned(),
            api: "openai-completions".to_owned(),
            base_url: None,
            context_window: Some(128_000),
            max_tokens: Some(8_192),
        },
    }
}

/// TS `runReviewer` in Round 2: records the reviewer dispatch authority and approves.
struct CapturingReviewer {
    authority: Arc<Mutex<Option<SubagentAuthorityV2>>>,
}

impl aiden_subagents::acceptance::SubagentAcceptanceReviewerRunnerV2 for CapturingReviewer {
    fn run<'a>(
        &'a self,
        input: aiden_subagents::acceptance::SubagentAcceptanceReviewerDispatchInput,
    ) -> aiden_subagents::background_runtime::BoxFuture<'a, Result<SubagentTaskResult, String>> {
        *self.authority.lock().unwrap() = Some(input.authority.clone());
        Box::pin(async {
            let mut review = make_child_result(Some("OK"));
            review.role = SubagentRole::Reviewer;
            review.structured_output_status = Some("valid".to_owned());
            review.structured_output = Some(json!({ "verdict": "approve", "summary": "OK", "blockers": [] }));
            Ok(review)
        })
    }
}

fn base_evaluate_input(
    policy: &ResolvedSubagentAcceptancePolicy,
    authority: &SubagentAuthorityV2,
    child_id: &str,
    root: &str,
) -> EvaluateSubagentAcceptanceInput {
    EvaluateSubagentAcceptanceInput {
        policy: policy.clone(),
        authority: authority.clone(),
        child_id: child_id.to_owned(),
        child_label: "Edit".to_owned(),
        original_task: "Edit".to_owned(),
        child_result: make_child_result(None),
        workspace_root: root.to_owned(),
        thinking_level: "low".to_owned(),
        worktree_summary: None,
        lsp_blocker_count: None,
        lsp_blockers: None,
        signal: CancellationToken::new(),
        host_verifier: None,
        run_reviewer: None,
        run_watchdog_boundary: None,
        on_milestone: None,
        on_acceptance_status: None,
        on_watchdog_status: None,
        record_acceptance: None,
        enabled: true,
        shell_enabled: true,
        lsp_prepass_enabled: true,
        now: Arc::new(now_ms),
        random_uuid: Arc::new(|| uuid::Uuid::new_v4().to_string()),
    }
}

/// ts: Round 2 security fixes: reviewer read-only tools, live runtime revocation mid-approval, detached/Full bridge host shell, and workspace folderPath mismatch
#[tokio::test]
async fn round_2_security_fixes_reviewer_read_only_tools_live_revocation_detached_host_shell_and_folder_path_mismatch()
{
    use aiden_subagent_tools::background::acceptance::{BackgroundLiveAuthorities, LiveAuthorityDriver};
    use aiden_subagent_tools::background::detach::{
        DetachableForegroundSubagentRun, SubagentBackgroundBridge, SubagentBackgroundDetachInput,
    };
    use aiden_subagent_tools::background::launch::{BackgroundSubagentLaunchInputV2, LiveSubagentWorkspace};
    use aiden_subagents::background_runtime::{
        AcceptBackgroundRunInput, BackgroundLifecycleHooks, BackgroundManifestMetadata,
        BackgroundSubagentCoordinatorV2, BackgroundSubagentLifecycleV2, MemoryBackgroundSubagentStore,
    };
    use aiden_subagents::child_runtime::{BuildProductionChildToolsInput, build_production_subagent_child_tools};
    use aiden_subagents::control_v2::{BackgroundControlBridge, SubagentControlChatScope};
    use aiden_subagents::wire::SubagentRunStateV2;
    use aiden_tools::subagent_coding::SubagentToolName;

    let ws_tmp = tempfile::tempdir().unwrap();
    let other_tmp = tempfile::tempdir().unwrap();
    let ws_dir = std::fs::canonicalize(ws_tmp.path()).unwrap().to_string_lossy().into_owned();
    let other_dir = std::fs::canonicalize(other_tmp.path()).unwrap().to_string_lossy().into_owned();
    let ws = make_workspace(&ws_dir, WorkspacePermission::Full);
    let read_ceiling =
        vec![SubagentToolName::ReadFile, SubagentToolName::ListDir, SubagentToolName::Glob, SubagentToolName::Grep];

    // Security #1: the reviewer the gate dispatches gets an authority whose assembled tools are
    // ONLY the 4 read tools under "ask" (zero write/shell/web/MCP/delegation), and none under "none".
    let reviewer_policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: true,
        spec: None,
        enabled: true,
    });
    let captured_reviewer: Arc<Mutex<Option<SubagentAuthorityV2>>> = Arc::default();
    let mut reviewer_input = base_evaluate_input(
        &reviewer_policy,
        &make_authority(&ws, "run-sec1-tools", SubagentExecutionModeV2::Background),
        "child-sec1",
        &ws_dir,
    );
    reviewer_input.run_reviewer = Some(Arc::new(CapturingReviewer { authority: Arc::clone(&captured_reviewer) }));
    evaluate_subagent_acceptance_gate_v2(reviewer_input).await;
    let reviewer_authority = captured_reviewer.lock().unwrap().clone().expect("reviewer dispatched");
    let assemble = |permission: &str| {
        let current = reviewer_authority.clone();
        build_production_subagent_child_tools(BuildProductionChildToolsInput {
            authority: Some(reviewer_authority.clone()),
            current_authority: Some(Arc::new(move || Some(current.clone()))),
            workspace_root: Some(std::path::PathBuf::from(&ws_dir)),
            read_tool_ceiling: read_ceiling.clone(),
            shell_enabled: true,
            mcp_mutations_enabled: true,
            permission: Some(permission.to_owned()),
            ..BuildProductionChildToolsInput::default()
        })
        .expect("reviewer tools assemble")
    };
    let assembled_ask = assemble("ask");
    let mut names: Vec<String> = assembled_ask.tools.iter().map(|tool| tool.name.clone()).collect();
    names.sort();
    assert_eq!(names, ["glob", "grep", "list_dir", "read_file"]);
    assert!(assembled_ask.workspace_write_approval_bindings.is_empty());
    assert!(assembled_ask.shell_approval_bindings.is_empty());
    assert!(assembled_ask.outbound_approval_bindings.is_empty());
    assert!(assembled_ask.mcp_mutation_approval_bindings.is_empty());
    assert!(assemble("none").tools.is_empty());

    // Security #4: workspace.folderPath !== workspaceRoot fails closed before approval/dispatch.
    let mismatched_ws = make_workspace(&other_dir, WorkspacePermission::Ask);
    let mismatch_auth = make_authority(&mismatched_ws, "run-sec4-mismatch", SubagentExecutionModeV2::Foreground);
    let mismatch_ran = Arc::new(AtomicBool::new(false));
    let ran = Arc::clone(&mismatch_ran);
    let mismatch_shell = make_host_shell(
        &mismatched_ws,
        &mismatch_auth,
        true,
        None,
        Arc::new(move |_| {
            ran.store(true, Ordering::SeqCst);
            Box::pin(async {
                Ok(SubagentShellResult {
                    outcome: SubagentShellOutcome::Exited,
                    exit_code: Some(0),
                    signal: None,
                    cleanup_confirmed: true,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })
        }),
    );
    let gate_spec = parse_subagent_acceptance_input(
        None,
        Some(&json!("echo ok")),
        Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
    )
    .unwrap()
    .expect("gate spec");
    let gate_policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Foreground,
        workspace_write: true,
        shell: true,
        spec: Some(&gate_spec),
        enabled: true,
    });
    // workspace_root deliberately differs from the workspace's folderPath (other_dir).
    let mismatch_outcome =
        evaluate(&gate_policy, &mismatch_auth, "child-sec4", make_child_result(None), &ws_dir, &mismatch_shell).await;
    assert_eq!(mismatch_outcome.status, SubagentAcceptanceStatus::Rejected);
    assert_eq!(mismatch_shell.approvals(), 0);
    assert!(!mismatch_ran.load(Ordering::SeqCst));

    // Security #2: the background runtime wraps the host shell's currentAuthority with live
    // activeAuthorities revocation, so stopping mid-approval blocks shell dispatch even though the
    // underlying closure keeps returning the stale authority.
    let ask_ws = make_workspace(&ws_dir, WorkspacePermission::Ask);
    let revoke_auth = make_authority(&ask_ws, "run-sec2-revoke", SubagentExecutionModeV2::Background);
    let live = Arc::new(BackgroundLiveAuthorities::new());
    let stale = revoke_auth.clone();
    let stale_current: aiden_subagent_tools::shell::broker::ShellCurrentAuthorityFn =
        Arc::new(move |run_id: &str| (run_id == stale.run_id).then(|| stale.clone()));
    let approval_opened = Arc::new(tokio::sync::Notify::new());
    let (approve_tx, approve_rx) = tokio::sync::oneshot::channel::<bool>();
    let approve_rx = Arc::new(Mutex::new(Some(approve_rx)));
    let dispatched_after_revoke = Arc::new(AtomicBool::new(false));
    let (opened, pending, dispatched) =
        (Arc::clone(&approval_opened), Arc::clone(&approve_rx), Arc::clone(&dispatched_after_revoke));
    let ask_ws_for_current = ask_ws.clone();
    let revoke_verifier = SubagentAcceptanceHostShellVerifier::new(SubagentAcceptanceHostShellDependencies {
        workspace: ask_ws.clone(),
        parent_permission: Some(ask_ws.permission),
        ledger: Arc::new(Mutex::new(SubagentApprovalLedgerV2::new())),
        journal: Arc::new(Journal::default()),
        current_authority: live.live_current_authority(stale_current),
        current_workspace: Arc::new(move |id| {
            let ws = ask_ws_for_current.clone();
            Box::pin(async move { (id == ws.id).then_some(ws) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        request_approval: Arc::new(move |_, _, _| {
            opened.notify_one();
            let receiver = pending.lock().unwrap().take();
            Box::pin(async move {
                match receiver {
                    Some(receiver) => Ok(receiver.await.unwrap_or(false)),
                    None => Ok(false),
                }
            })
        }),
        pre_granted_shell_run_grant: None,
        run_shell: Some(Arc::new(move |_| {
            dispatched.store(true, Ordering::SeqCst);
            Box::pin(async {
                Ok(SubagentShellResult {
                    outcome: SubagentShellOutcome::Exited,
                    exit_code: Some(0),
                    signal: None,
                    cleanup_confirmed: true,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })
        })),
        binary: None,
        registry: None,
        platform: None,
        now: None,
        random_uuid: None,
    });
    let gate_no_review = json!({
        "mode": "verified",
        "verify": { "command": "echo ok", "timeoutMs": 5_000 },
        "reviewRequired": false,
    });
    let no_review_spec = parse_subagent_acceptance_input(
        Some(&gate_no_review),
        None,
        Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
    )
    .unwrap()
    .expect("verified spec");
    let no_review_policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: true,
        spec: Some(&no_review_spec),
        enabled: true,
    });
    let lifecycle = Arc::new(BackgroundSubagentLifecycleV2::new(
        Arc::new(MemoryBackgroundSubagentStore::new()),
        BackgroundLifecycleHooks::default(),
        None,
    ));
    let gated = Arc::new(AcceptanceGatedDriver {
        coordinator: std::sync::OnceLock::new(),
        deps: aiden_subagents::supervisor::SupervisorAcceptanceDependencies {
            host_verifier: Some(Arc::new(revoke_verifier)),
            shell_enabled: true,
            ..Default::default()
        },
        authority: revoke_auth.clone(),
        request: aiden_subagents::contracts::SubagentTaskRequest {
            previous_run_id: None,
            role: SubagentRole::Implementer,
            label: "Revoke mid-approval".to_owned(),
            task: "Edit gated".to_owned(),
            max_turns: None,
            capabilities: None,
            model: None,
            effort: None,
            worktree: None,
            output_schema: None,
            acceptance: Some(gate_no_review.clone()),
            agent: None,
        },
        workspace_root: ws_dir.clone(),
    });
    let coordinator = Arc::new(BackgroundSubagentCoordinatorV2::new(
        Arc::clone(&lifecycle),
        Arc::new(LiveAuthorityDriver::new(gated.clone(), Arc::clone(&live))),
    ));
    gated.coordinator.set(Arc::downgrade(&coordinator)).ok();
    let opened_wait = approval_opened.notified();
    coordinator
        .launch_with_manifest(
            AcceptBackgroundRunInput {
                authority: revoke_auth.clone(),
                snapshot: make_background_snapshot(&revoke_auth),
                task: "Edit gated".to_owned(),
                group_id: Some("group-sec2".to_owned()),
                resumed_from_run_id: None,
            },
            BackgroundManifestMetadata {
                acceptance_policy_digest: Some(no_review_policy.policy_digest.clone()),
                ..BackgroundManifestMetadata::default()
            },
        )
        .await
        .expect("launch");
    tokio::time::timeout(std::time::Duration::from_secs(10), opened_wait).await.expect("approval opened");
    // Stop/revoke while approval is pending, then resolve the approval as allowed.
    let scope = SubagentControlChatScope { chat_id: "chat-acc".to_owned(), workspace_id: ask_ws.id.clone() };
    coordinator.stop_for_chat(&scope, "run-sec2-revoke").await.expect("stop").expect("owned run");
    approve_tx.send(true).ok();
    assert!(coordinator.wait_for_idle(10_000).await, "revoked run settles");
    let revoked = lifecycle.get("run-sec2-revoke").await.unwrap().expect("run");
    assert!(!dispatched_after_revoke.load(Ordering::SeqCst));
    assert_ne!(revoked.snapshot.state, SubagentRunStateV2::Completed);
    coordinator.shutdown().await.unwrap();

    // Security #3: detaching a foreground gate run into background wires acceptanceHostShell even
    // in Full mode without an approval prompt, and never spoofs folderPath when the run's
    // workspaceRoot drifted without a worktree record.
    let detach = |run_id: &'static str, workspace_root: String| {
        let launched: Arc<Mutex<Option<BackgroundSubagentLaunchInputV2>>> = Arc::default();
        let sink = Arc::clone(&launched);
        let detachable = DetachableForegroundSubagentRun {
            run_id: run_id.to_owned(),
            group_id: format!("group-{run_id}"),
            authority: make_authority(&ws, run_id, SubagentExecutionModeV2::Foreground),
            task: aiden_subagents::contracts::SubagentTaskRequest {
                previous_run_id: None,
                role: SubagentRole::Implementer,
                label: "Detached Gate".to_owned(),
                task: "Edit and verify".to_owned(),
                max_turns: None,
                capabilities: None,
                model: None,
                effort: None,
                worktree: None,
                output_schema: None,
                acceptance: Some(gate_no_review.clone()),
                agent: None,
            },
            runtime: retry_runtime(),
            thinking_level: "low".to_owned(),
            workspace_root,
            has_allocated_worktree: false,
            worktree_summary: None,
            custom_agent: None,
            agent_refinement: None,
            agent_memory_prompt: None,
            watchdog_controller: None,
            has_upfront_background_grants: true,
            wait_for_result: Arc::new(|_| Box::pin(async { make_child_result(None) })),
            steer: None,
            cancel: Arc::new(|_| {}),
            mark_detached: Arc::new(|_| {}),
        };
        let bridge = SubagentBackgroundBridge::new(SubagentBackgroundDetachInput {
            generation_id: "gen-sec3".to_owned(),
            chat_id: "chat-acc".to_owned(),
            workspace: LiveSubagentWorkspace {
                id: ws.id.clone(),
                name: ws.name.clone(),
                folder_path: Some(ws_dir.clone()),
                permission: "full".to_owned(),
                managed_worktree: None,
                created_at: 1_000,
                updated_at: 1_000,
            },
            owner_document_id: "doc-acc-1".to_owned(),
            get_owner_document_id: None,
            generation_permission: None,
            inherited_ceiling: vec!["read_file".to_owned()],
            lsp_prepass_enabled: None,
            create_watchdog_controller: None,
            detach_foreground_run: Arc::new(move |id| (id == run_id).then(|| detachable.clone())),
            has_pending_escalation: None,
            current_workspace: None,
            validate_workspace: None,
            chat_exists: None,
            worktree_manager: None,
            worktree_record: None,
            detach_runtime_child: None,
            reattach_runtime_child: None,
            launch: Arc::new(move |payload| {
                *sink.lock().unwrap() = Some(payload);
                Box::pin(async { Ok(()) })
            }),
            is_background_enabled: Arc::new(|| true),
            is_worktree_enabled: Arc::new(|| true),
            shell_binary: Some(std::path::PathBuf::from("/bin/sh")),
            store_is_v2: true,
            now: Arc::new(now_ms),
            random_uuid: Arc::new(|| uuid::Uuid::new_v4().to_string()),
        });
        (bridge, launched)
    };
    let (full_bridge, full_launched) = detach("run-fg-gate", ws_dir.clone());
    full_bridge.detach_run("run-fg-gate").await.expect("detached gate run");
    let detached_plan = full_launched
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|payload| payload.execution.acceptance_host_shell.clone())
        .expect("detached foreground gate run must receive acceptanceHostShell");
    assert_eq!(detached_plan.effective_workspace.folder_path.as_deref(), Some(ws_dir.as_str()));

    let (drift_bridge, drift_launched) = detach("run-fg-drift", other_dir.clone());
    drift_bridge.detach_run("run-fg-drift").await.expect("detached drifted run");
    let drift_plan = drift_launched
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|payload| payload.execution.acceptance_host_shell.clone())
        .expect("drifted detach still receives acceptanceHostShell");
    // folderPath stays ws_dir (unspoofed), so the host verify fails closed against workspaceRoot
    // other_dir (Security #4 above).
    assert_eq!(drift_plan.effective_workspace.folder_path.as_deref(), Some(ws_dir.as_str()));
    assert_eq!(drift_plan.workspace_root, other_dir);
    // The background batch launch (`launchBackgroundBatch`) lives in the desktop host, which wires
    // `acceptance_host_shell: Some(approval_plan)` for every permission (no approval prompt
    // needed); the desktop e2e `background_verify_command_under_ask_waits_in_needs_attention_for_its_card`
    // drives that path end to end.
}

/// `MemoryFileStorage` + `createSubagentRunStoreV2(..., { storageFactory })` seeded with an empty
/// committed V2 store, for the blast-radius case.
mod blast_store {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use aiden_subagents::background_runtime::{BackgroundSubagentStorePort, BoxFuture};
    use aiden_subagents::run_store_io::{
        BoxStorageFuture, SubagentRunStoreFailure, SubagentRunStoreReadResult, SubagentRunStoreStorage,
        SubagentRunStoreStorageError,
    };
    use aiden_subagents::run_store_v2::{BackgroundSubagentRunV2, SubagentRunStoreV2, SubagentRunStoreV2Options};

    #[derive(Default)]
    pub struct FileState {
        pub contents: Option<Vec<u8>>,
        generation: u64,
    }

    struct MemoryFileStorage(Arc<Mutex<FileState>>);

    fn generation_of(state: &FileState) -> String {
        if state.contents.is_some() { format!("{:x}-1-1-1-1-1-1-1-1", state.generation) } else { "missing".to_owned() }
    }

    impl SubagentRunStoreStorage for MemoryFileStorage {
        fn cleanup(&self) -> BoxStorageFuture<'_, bool> {
            Box::pin(async { Ok(false) })
        }
        fn read(&self) -> BoxStorageFuture<'_, SubagentRunStoreReadResult> {
            Box::pin(async {
                let st = self.0.lock().unwrap();
                Ok(match &st.contents {
                    None => SubagentRunStoreReadResult::Missing,
                    Some(c) => SubagentRunStoreReadResult::Data { contents: c.clone(), generation: generation_of(&st) },
                })
            })
        }
        fn write<'a>(&'a self, expected: &'a str, contents: &'a str) -> BoxStorageFuture<'a, String> {
            Box::pin(async move {
                let mut st = self.0.lock().unwrap();
                if expected != generation_of(&st) {
                    return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
                }
                st.contents = Some(contents.as_bytes().to_vec());
                st.generation += 1;
                Ok(generation_of(&st))
            })
        }
        fn sync_directory(&self) -> BoxStorageFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
        fn close(&self) -> BoxStorageFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    pub fn seeded() -> Arc<Mutex<FileState>> {
        let seed = serde_json::json!({
            "version": 2,
            "storeRevision": 1,
            "migration": {
                "status": "committed",
                "adapterVersion": 1,
                "source": "missing",
                "sourceGeneration": "missing",
                "sourceSha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                "migratedAt": 1
            },
            "snapshots": [],
            "manifests": [],
            "approvals": [],
            "effects": [],
            "backgroundRuns": [],
            "acceptanceRecords": [],
            "pendingChatDeletions": [],
            "deletionTransactions": []
        });
        Arc::new(Mutex::new(FileState {
            contents: Some(format!("{}\n", serde_json::to_string_pretty(&seed).unwrap()).into_bytes()),
            generation: 1,
        }))
    }

    pub fn store(state: &Arc<Mutex<FileState>>) -> SubagentRunStoreV2 {
        let state = Arc::clone(state);
        SubagentRunStoreV2::new(
            PathBuf::from("/tmp/aiden-acc-blast2-mem"),
            SubagentRunStoreV2Options {
                storage_factory: Some(Arc::new(move |_| Arc::new(MemoryFileStorage(Arc::clone(&state))))),
                ..SubagentRunStoreV2Options::default()
            },
        )
    }

    /// TS `store: { selection: "v2", background: v2Store.background }`.
    pub struct BackgroundPort(pub Arc<SubagentRunStoreV2>);

    impl BackgroundSubagentStorePort for BackgroundPort {
        fn get<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<Option<BackgroundSubagentRunV2>, String>> {
            Box::pin(async move { self.0.background_get(run_id).await.map_err(|e| e.0) })
        }
        fn put<'a>(
            &'a self,
            run: BackgroundSubagentRunV2,
            expected_revision: Option<u64>,
        ) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async move { self.0.background_put(run, expected_revision).await.map_err(|e| e.0) })
        }
        fn list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<BackgroundSubagentRunV2>, String>> {
            Box::pin(async move { self.0.background_list().await.map_err(|e| e.0) })
        }
    }
}

type BlastChildFn = Arc<dyn Fn(&aiden_subagents::supervisor::SupervisorChildInput) -> SubagentTaskResult + Send + Sync>;

/// The TS `new SubagentSupervisor({ prepareRun: persistence.prepareRun, runChild,
/// runAcceptanceReviewer })` callbacks for the blast-radius case: runs prepare through the real
/// foreground persistence (or mint a plain authority), and the prepared host verify shell runs
/// a stubbed `runShell` printing `{"ok":true}`.
struct BlastHooks {
    workspace: WorkspaceRecord,
    persistence: Option<Arc<aiden_subagents::foreground_persistence::ForegroundSubagentPersistenceV2>>,
    host_stdout: Option<String>,
    reviewer: Option<Arc<dyn aiden_subagents::acceptance::SubagentAcceptanceReviewerRunnerV2>>,
    child: BlastChildFn,
}

impl aiden_subagents::supervisor::SupervisorHooks for BlastHooks {
    fn prepare_run_v2<'a>(
        &'a self,
        input: aiden_subagents::supervisor::PrepareSupervisorRunInput,
    ) -> aiden_subagents::acceptance::BoxFuture<'a, Result<aiden_subagents::supervisor::PreparedSubagentRunV2, String>>
    {
        use aiden_subagents::foreground_persistence::{ForegroundImplicitImplementer, PrepareForegroundRunInput};
        use aiden_subagents::supervisor::{PreparedRunDisposition, PreparedSubagentRunV2};
        Box::pin(async move {
            let run_id = input.identity.run_id.clone();
            let Some(persistence) = self.persistence.clone() else {
                // TS foreground persistence mints `treeRootId: tree-<generationId>`, never the run.
                let mut authority = make_authority(&self.workspace, &run_id, SubagentExecutionModeV2::Foreground);
                authority.tree_root_id = format!("tree-{}", authority.generation_id);
                return Ok(PreparedSubagentRunV2 { authority: Some(authority), ..PreparedSubagentRunV2::default() });
            };
            let implementer = input.task.role == SubagentRole::Implementer;
            let prepared = persistence
                .prepare_run_with_implicit(
                    PrepareForegroundRunInput {
                        run_id: run_id.clone(),
                        group_id: input.identity.group_id.clone(),
                        child_id: input.identity.child_id.clone(),
                        task: input.task,
                        requested_capabilities: input.requested_capabilities,
                        context_mode: input.context_mode,
                        context_revision: input.context_revision,
                        deadline_ms: input.deadline_ms,
                        child_model_override: None,
                    },
                    ForegroundImplicitImplementer { write: implementer, shell: implementer },
                )
                .await?;
            let (complete_p, complete_run) = (Arc::clone(&persistence), run_id.clone());
            let (progress_p, progress_run) = (Arc::clone(&persistence), run_id.clone());
            Ok(PreparedSubagentRunV2 {
                authority: prepared.authority,
                manifest: prepared.manifest,
                complete: Some(Arc::new(move |result: &SubagentTaskResult| {
                    complete_p.complete(&complete_run, Some(result));
                    PreparedRunDisposition::Accepted
                })),
                record_acceptance_progress: Some(Arc::new(move |update| {
                    progress_p.record_acceptance_progress(&progress_run, update);
                })),
                ..PreparedSubagentRunV2::default()
            })
        })
    }

    fn run_child<'a>(
        &'a self,
        input: aiden_subagents::supervisor::SupervisorChildInput,
    ) -> aiden_subagents::acceptance::BoxFuture<'a, Result<SubagentTaskResult, String>> {
        let out = (self.child)(&input);
        Box::pin(async move { Ok(out) })
    }

    fn acceptance_dependencies(
        &self,
        _identity: &aiden_subagents::supervisor::SubagentRunIdentity,
        _task: &aiden_subagents::contracts::SubagentTaskRequest,
        authority: &SubagentAuthorityV2,
    ) -> aiden_subagents::supervisor::SupervisorAcceptanceDependencies {
        aiden_subagents::supervisor::SupervisorAcceptanceDependencies {
            host_verifier: self.host_stdout.as_ref().map(|stdout| {
                let host = make_host_shell(&self.workspace, authority, true, None, shell_result(stdout.clone(), true));
                host.verifier as Arc<dyn aiden_subagents::acceptance::SubagentAcceptanceHostVerifier>
            }),
            run_reviewer: self.reviewer.clone(),
            shell_enabled: self.host_stdout.is_some(),
            ..Default::default()
        }
    }
}

/// `createForegroundSubagentPersistenceV2({ store: dispatcher, ... })` whose upserts are captured
/// for the real `SubagentRunStoreV2`.
type CapturedUpserts = Arc<
    Mutex<
        Vec<(
            aiden_subagents::wire::SubagentRunSnapshot,
            Option<aiden_subagents::run_store_v2::SubagentPrivateRunManifestV2>,
        )>,
    >,
>;

fn blast_persistence(
    generation_id: &str,
    chat_id: &str,
    ws_dir: &str,
    shell_enabled: bool,
    upserts: &CapturedUpserts,
) -> aiden_subagents::foreground_persistence::ForegroundSubagentPersistenceV2 {
    use aiden_subagents::foreground_persistence::{
        ForegroundModelMeta, ForegroundPersistenceConfig, ForegroundSubagentPersistenceV2, ForegroundWorkspaceMeta,
    };
    let sink = Arc::clone(upserts);
    ForegroundSubagentPersistenceV2::new(ForegroundPersistenceConfig {
        selection: aiden_subagents::run_store_v2::SubagentRunStoreSelection::V2,
        generation_id: generation_id.to_owned(),
        chat_id: chat_id.to_owned(),
        workspace: ForegroundWorkspaceMeta {
            id: "ws-acc".to_owned(),
            folder_path: ws_dir.to_owned(),
            permission: "full".to_owned(),
            updated_at: 1_000,
        },
        parent_model: ForegroundModelMeta {
            provider_id: "openai".to_owned(),
            model_id: "gpt-4.1-mini".to_owned(),
            context_window: Some(128_000),
            thinking_level: "low".to_owned(),
        },
        owner_document_id: format!("doc-{generation_id}"),
        permission: "full".to_owned(),
        generation_permission: None,
        write_enabled: true,
        shell_enabled,
        shell_binary_available: shell_enabled,
        web_enabled: false,
        mcp_mutations_enabled: false,
        mcp_mutation_host_available: false,
        has_approval_callback: true,
        mcp_inventory: Vec::new(),
        control: None,
        clock: None,
        on_upsert: Some(Arc::new(move |snapshot, manifest| sink.lock().unwrap().push((snapshot, manifest)))),
    })
}

/// `new SubagentSupervisor({ generationId, chatId, workspaceId, projector, ... })` with an
/// optional `SubagentEventProjector({ onSnapshot: persistence.upsert })`.
fn blast_supervisor(
    generation_id: &str,
    chat_id: &str,
    hooks: BlastHooks,
    with_projector: bool,
) -> (
    aiden_subagents::supervisor::SubagentSupervisor,
    Option<Arc<tokio::sync::Mutex<aiden_subagents::event_projector::SubagentEventProjector>>>,
) {
    use aiden_subagents::event_projector::{SubagentEventProjector, SubagentEventProjectorOptions};
    use aiden_subagents::supervisor::{SubagentSupervisor, SubagentSupervisorConfig, SupervisorPolicy};
    let workspace_root = hooks.workspace.folder_path.clone().unwrap_or_default();
    let projector = hooks.persistence.clone().filter(|_| with_projector).map(|persistence| {
        Arc::new(tokio::sync::Mutex::new(SubagentEventProjector::new(SubagentEventProjectorOptions {
            generation_id: generation_id.to_owned(),
            chat_id: chat_id.to_owned(),
            workspace_id: "ws-acc".to_owned(),
            persist: Some(Arc::new(move |snapshot| {
                let persistence = Arc::clone(&persistence);
                Box::pin(async move { persistence.upsert(&snapshot).await.map(|_| ()) })
            })),
            publish: None,
            publish_context_usage: None,
            now: None,
        })))
    });
    let supervisor = SubagentSupervisor::new(
        SubagentSupervisorConfig {
            generation_id: generation_id.to_owned(),
            chat_id: chat_id.to_owned(),
            workspace_id: "ws-acc".to_owned(),
            provider_id: "openai".to_owned(),
            model_id: "gpt-4.1-mini".to_owned(),
            thinking_level: "low".to_owned(),
            default_execution: SubagentExecutionModeV2::Foreground,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: projector.clone(),
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        },
        Arc::new(hooks),
    )
    // TS `workspaceRoot: wsDir, permission: "full"`.
    .with_workspace_root(workspace_root, true)
    .with_permission("full");
    (supervisor, projector)
}

/// Replays the persistence's captured upserts into the real V2 run store in revision order
/// (TS `persistence.upsert` -> `store.upsert(canonical, manifest)`); returns the first rejection.
async fn persist_captured(
    store: &aiden_subagents::run_store_v2::SubagentRunStoreV2,
    upserts: &CapturedUpserts,
) -> Option<String> {
    let mut items: Vec<_> = std::mem::take(&mut *upserts.lock().unwrap())
        .into_iter()
        .filter_map(|(snapshot, manifest)| match snapshot {
            aiden_subagents::wire::SubagentRunSnapshot::V2(v2) => manifest.map(|m| (*v2, m)),
            aiden_subagents::wire::SubagentRunSnapshot::V1(_) => None,
        })
        .collect();
    items.sort_by_key(|(snapshot, _)| (snapshot.run_id.clone(), snapshot.revision));
    for (snapshot, manifest) in items {
        if let Err(error) = store.upsert(snapshot, manifest).await {
            return Some(error.0);
        }
    }
    None
}

fn json_gate_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "required": ["ok"],
        "additionalProperties": false,
        "properties": { "ok": { "type": "boolean" } },
    })
}

/// ts: Round 2 blast-radius fixes: foreground/background SubagentRunStoreV2 manifest persistence with JSON host_gate, foreground attestation prompt, rejected outputSchema suppression, and foreground retry fail-closed
#[tokio::test]
async fn round_2_blast_radius_fixes_manifest_persistence_with_json_host_gate_attestation_prompt_rejected_output_schema_and_retry_fail_closed()
 {
    use aiden_subagent_tools::background::foreground_retry::{
        SubagentRetryPreparationDependenciesV2, SubagentRetryPreparationRequestV2, SubagentRetryStoreV2,
        create_subagent_retry_preparation_adapter_v2,
    };
    use aiden_subagents::background_runtime::{
        AcceptBackgroundRunInput, BackgroundLifecycleHooks, BackgroundManifestMetadata,
        BackgroundSubagentCoordinatorV2, BackgroundSubagentLifecycleV2,
    };
    use aiden_subagents::contracts::{ParseSubagentToolRequestOptions, SubagentTaskRequest};
    use aiden_subagents::role_catalog::{SubagentRolePromptAuthority, subagent_role_system_prompt};
    use aiden_subagents::run_store_v2::SubagentStructuredOutputStatus;
    use aiden_subagents::wire::{SubagentMilestoneKind, SubagentRunStateV2};

    let ws_tmp = tempfile::tempdir().unwrap();
    let ws_dir = std::fs::canonicalize(ws_tmp.path()).unwrap().to_string_lossy().into_owned();
    let ws = make_workspace(&ws_dir, WorkspacePermission::Full);
    let file = blast_store::seeded();
    let v2_store = Arc::new(blast_store::store(&file));
    v2_store.initialize().await.unwrap();
    let parse_options = ParseSubagentToolRequestOptions::default();

    // Blast #1 + #2 (Foreground): supervisor + foreground persistence + projector + real
    // SubagentRunStoreV2 across queued -> running -> verifying -> completed with
    // gate: { output: "json", schema } and NO task.outputSchema.
    let fg_upserts: CapturedUpserts = Arc::default();
    let persistence = Arc::new(blast_persistence("gen-blast-fg", "chat-blast", &ws_dir, true, &fg_upserts));
    let (fg_supervisor, fg_projector) = blast_supervisor(
        "gen-blast-fg",
        "chat-blast",
        BlastHooks {
            workspace: ws.clone(),
            persistence: Some(Arc::clone(&persistence)),
            host_stdout: Some(json!({ "ok": true }).to_string()),
            reviewer: None,
            child: Arc::new(|_| make_child_result(Some("Edited cleanly"))),
        },
        true,
    );
    let fg_formatted = fg_supervisor
        .execute_input(
            &json!({ "tasks": [{
                "role": "implementer",
                "label": "FG JSON Gate",
                "task": "Run JSON gate without outputSchema",
                "gate": {
                    "command": "node -e 'process.stdout.write(JSON.stringify({ok:true}))'",
                    "timeoutMs": 10_000,
                    "output": "json",
                    "schema": json_gate_schema(),
                },
            }] }),
            parse_options.clone(),
        )
        .await
        .unwrap();
    fg_projector.as_ref().unwrap().lock().await.flush().await;
    let upsert_error = persist_captured(&v2_store, &fg_upserts).await;
    assert_eq!(upsert_error, None, "SubagentRunStoreV2 upsert must not reject");
    assert!(fg_formatted.contains("Acceptance: accepted"), "{fg_formatted}");
    assert!(fg_formatted.contains("Structured Output (host_gate): valid"), "{fg_formatted}");
    let persisted = v2_store.list_by_chat("chat-blast").await.unwrap();
    assert_eq!(persisted.len(), 1);
    let fg_snap = persisted[0].clone();
    assert_eq!(fg_snap.state, SubagentRunStateV2::Completed);
    assert_eq!(fg_snap.acceptance_status, Some(SubagentAcceptanceStatus::Accepted));
    assert!(fg_snap.milestones.as_deref().unwrap_or_default().contains(&SubagentMilestoneKind::Verifying));
    let raw_db: serde_json::Value =
        serde_json::from_slice(file.lock().unwrap().contents.as_deref().expect("store data")).unwrap();
    let fg_manifest = raw_db["manifests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["runId"] == json!(fg_snap.run_id))
        .expect("foreground manifest")
        .clone();
    assert_eq!(fg_manifest["provenance"], json!("v2_native"));
    assert!(fg_manifest.get("outputSchemaDigest").is_none());
    assert!(fg_manifest["acceptancePolicyDigest"].as_str().is_some_and(|d| !d.is_empty()));
    assert_eq!(fg_manifest["structuredOutputStatus"], json!("valid"));
    assert_eq!(fg_manifest["acceptanceStatus"], json!("accepted"));

    // Blast #2 (Background): a background gate { output: "json" } without task.outputSchema
    // persists through the real SubagentRunStoreV2 (its validity check accepts the
    // structuredOutputStatus beside the acceptance policy digest).
    let bg_auth = make_authority(&ws, "run-blast-bg-json", SubagentExecutionModeV2::Background);
    let bg_raw_gate = json!({
        "mode": "verified",
        "verify": { "command": "echo json", "timeoutMs": 5_000, "output": "json", "schema": json_gate_schema() },
        "reviewRequired": false,
    });
    let bg_gate_spec = parse_subagent_acceptance_input(
        Some(&bg_raw_gate),
        None,
        Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
    )
    .unwrap();
    let bg_policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: true,
        spec: bg_gate_spec.as_ref(),
        enabled: true,
    });
    let bg_host = make_host_shell(&ws, &bg_auth, true, None, shell_result(json!({ "ok": true }).to_string(), true));
    let (record_tx, mut record_rx) = tokio::sync::mpsc::unbounded_channel();
    let record_store = Arc::clone(&v2_store);
    let record_writer = tokio::spawn(async move {
        while let Some(record) = record_rx.recv().await {
            record_store.upsert_acceptance_record(record).await.expect("acceptance record persists");
        }
    });
    let lifecycle = Arc::new(BackgroundSubagentLifecycleV2::new(
        Arc::new(blast_store::BackgroundPort(Arc::clone(&v2_store))),
        BackgroundLifecycleHooks::default(),
        None,
    ));
    let driver = Arc::new(AcceptanceGatedDriver {
        coordinator: std::sync::OnceLock::new(),
        deps: aiden_subagents::supervisor::SupervisorAcceptanceDependencies {
            host_verifier: Some(bg_host.verifier.clone()),
            record_acceptance: Some(Arc::new(move |record| {
                drop(record_tx.send(record));
                Box::pin(async {})
            })),
            shell_enabled: true,
            ..Default::default()
        },
        authority: bg_auth.clone(),
        request: SubagentTaskRequest {
            previous_run_id: None,
            role: SubagentRole::Implementer,
            label: "BG JSON Gate".to_owned(),
            task: "BG JSON gate".to_owned(),
            max_turns: None,
            capabilities: None,
            model: None,
            effort: None,
            worktree: None,
            output_schema: None,
            acceptance: Some(bg_raw_gate.clone()),
            agent: None,
        },
        workspace_root: ws_dir.clone(),
    });
    let coordinator = Arc::new(BackgroundSubagentCoordinatorV2::new(Arc::clone(&lifecycle), driver.clone()));
    driver.coordinator.set(Arc::downgrade(&coordinator)).ok();
    coordinator
        .launch_with_manifest(
            AcceptBackgroundRunInput {
                authority: bg_auth.clone(),
                snapshot: make_background_snapshot(&bg_auth),
                task: "BG JSON gate".to_owned(),
                group_id: Some("group-blast-bg".to_owned()),
                resumed_from_run_id: None,
            },
            BackgroundManifestMetadata {
                acceptance_policy_digest: Some(bg_policy.policy_digest.clone()),
                ..BackgroundManifestMetadata::default()
            },
        )
        .await
        .expect("background launch");
    assert!(coordinator.wait_for_idle(10_000).await, "background run settles");
    let bg_completed = v2_store.background_get("run-blast-bg-json").await.unwrap().expect("persisted background run");
    assert_eq!(bg_completed.snapshot.state, SubagentRunStateV2::Completed);
    assert_eq!(bg_completed.snapshot.acceptance_status, Some(SubagentAcceptanceStatus::Accepted));
    assert_eq!(bg_completed.structured_output_status, Some(SubagentStructuredOutputStatus::Validated));
    assert_eq!(bg_completed.manifest.output_schema_digest, None);
    assert!(bg_completed.manifest.acceptance_policy_digest.is_some());
    coordinator.shutdown().await.unwrap();

    // Blast #3: the foreground supervisor passes acceptanceAttestationRequired: true for omitted
    // acceptance and acceptance: "auto" on writers when foreground acceptance is active, and the
    // role prompt carries the ACCEPTANCE: guidance when enabled.
    let seen_attestation_flags: Arc<Mutex<Vec<bool>>> = Arc::default();
    let seen = Arc::clone(&seen_attestation_flags);
    let att_upserts: CapturedUpserts = Arc::default();
    let att_persistence = Arc::new(blast_persistence("gen-blast-att", "chat-blast", &ws_dir, true, &att_upserts));
    // TS `prepareRun: (prepInput) => persistence.prepareRun(prepInput)`, no projector.
    let (att_supervisor, _) = blast_supervisor(
        "gen-blast-att",
        "chat-blast",
        BlastHooks {
            workspace: ws.clone(),
            persistence: Some(att_persistence),
            host_stdout: Some(String::new()),
            reviewer: None,
            child: Arc::new(move |input| {
                seen.lock().unwrap().push(input.acceptance_attestation_required);
                make_child_result(None)
            }),
        },
        false,
    );
    att_supervisor
        .execute_input(
            &json!({ "tasks": [
                { "role": "implementer", "label": "Omitted Default", "task": "Edit A" },
                { "role": "implementer", "label": "Explicit Auto", "task": "Edit B", "acceptance": "auto" },
            ] }),
            parse_options.clone(),
        )
        .await
        .unwrap();
    assert_eq!(*seen_attestation_flags.lock().unwrap(), vec![true, true]);
    let prompt_with_attestation = subagent_role_system_prompt(
        SubagentRole::Implementer,
        &SubagentRolePromptAuthority {
            workspace_read: true,
            workspace_write: true,
            shell: true,
            permission: Some("full".to_owned()),
            acceptance_attestation_required: true,
            ..SubagentRolePromptAuthority::default()
        },
    );
    assert!(
        regex::Regex::new(r"ACCEPTANCE:\s*passed").unwrap().is_match(&prompt_with_attestation),
        "{prompt_with_attestation}"
    );

    // Blast #4: a rejected acceptance gate with outputSchema clears structuredOutput and never
    // leaks "Verified structured output (JSON)" or "Structured Output: valid".
    let (rejected_supervisor, _) = blast_supervisor(
        "gen-blast-rej-so",
        "chat-blast",
        BlastHooks {
            workspace: ws.clone(),
            persistence: None,
            host_stdout: None,
            reviewer: None,
            child: Arc::new(|_| {
                let mut result = make_child_result(Some("Edited without attestation line."));
                result.structured_output = Some(json!({ "ok": true }));
                result.structured_output_status = Some("valid".to_owned());
                result
            }),
        },
        false,
    );
    let rejected_output_text = rejected_supervisor
        .execute_input(
            &json!({ "tasks": [{
                "role": "implementer",
                "label": "Schema + Rejected Gate",
                "task": "Edit with schema",
                "outputSchema": json_gate_schema(),
                "acceptance": "checked",
            }] }),
            parse_options.clone(),
        )
        .await
        .unwrap();
    assert!(rejected_output_text.contains("Status: failed"), "{rejected_output_text}");
    assert!(rejected_output_text.contains("Acceptance: rejected"), "{rejected_output_text}");
    assert!(!rejected_output_text.contains("Verified structured output (JSON)"), "{rejected_output_text}");
    assert!(!rejected_output_text.contains("Structured Output: valid"), "{rejected_output_text}");

    // Blast #5b: foreground retry preparation fails closed when the source has an
    // acceptanceStatus or record.
    let record_reader = Arc::clone(&v2_store);
    let retry_adapter = create_subagent_retry_preparation_adapter_v2(SubagentRetryPreparationDependenciesV2 {
        store: SubagentRetryStoreV2 {
            selection_v2: true,
            reserve_run: Arc::new(|_| Box::pin(async { Ok(()) })),
            release_run_reservation: Arc::new(|_| {}),
            upsert: Arc::new(|_| Box::pin(async { Ok(()) })),
            has_acceptance_record: Some(Arc::new(move |run_id: String| {
                let store = Arc::clone(&record_reader);
                Box::pin(async move { store.get_acceptance_record(&run_id).await.ok().flatten().is_some() })
            })),
        },
        control_update: Arc::new(|(_id, snapshot)| Box::pin(async move { Ok(snapshot) })),
        get_chat: Arc::new(|_| Box::pin(async { None })),
        get_workspace: Arc::new(|_| Box::pin(async { None })),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|_| Box::pin(async { Ok(retry_runtime()) })),
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: None,
        run_child: Arc::new(|_| Box::pin(async { Ok(make_child_result(None)) })),
        write_enabled: Some(Arc::new(|| true)),
        file_mutator_binary: None,
        has_request_approval: true,
        capture_fork_context: None,
        on_snapshot: None,
        now: Arc::new(now_ms),
        random_uuid: Arc::new(|| uuid::Uuid::new_v4().to_string()),
    });
    let retry_error = retry_adapter
        .prepare(SubagentRetryPreparationRequestV2 {
            retry_of_run_id: fg_snap.run_id.clone(),
            source: fg_snap.clone(),
            owner_document_id: "doc-blast".to_owned(),
            run_id: "run-retry-blocked-1".to_owned(),
            child_id: "child-retry-blocked-1".to_owned(),
            group_id: "group-retry-blocked-1".to_owned(),
        })
        .await
        .err()
        .expect("foreground retry fails closed");
    assert!(
        retry_error.to_lowercase().contains("acceptance gate specification is no longer available"),
        "{retry_error}"
    );

    // Round 2 parity: shellEnabled: false + acceptanceGatesEnabled + acceptanceReviewerAvailable
    // pins the acceptancePolicyDigest at prepareRun, so the projector + SubagentRunStoreV2 persist
    // a default foreground writer run without a manifest-progression rejection.
    let no_shell_upserts: CapturedUpserts = Arc::default();
    let no_shell_persistence = Arc::new(
        blast_persistence("gen-blast-noshell", "chat-blast-noshell", &ws_dir, false, &no_shell_upserts)
            .with_acceptance(true, true),
    );
    let (no_shell_supervisor, no_shell_projector) = blast_supervisor(
        "gen-blast-noshell",
        "chat-blast-noshell",
        BlastHooks {
            workspace: ws.clone(),
            persistence: Some(no_shell_persistence),
            host_stdout: None,
            reviewer: Some(Arc::new(DirCheckingReviewer { saw_dir_alive: Arc::new(AtomicBool::new(false)) })),
            child: Arc::new(|_| make_child_result(None)),
        },
        true,
    );
    let no_shell_formatted = no_shell_supervisor
        .execute_input(
            &json!({ "tasks": [{ "role": "implementer", "label": "No-Shell Writer", "task": "Edit file" }] }),
            parse_options,
        )
        .await
        .unwrap();
    no_shell_projector.as_ref().unwrap().lock().await.flush().await;
    let no_shell_error = persist_captured(&v2_store, &no_shell_upserts).await;
    assert_eq!(no_shell_error, None, "No-shell upsert failed");
    assert!(no_shell_formatted.contains("Acceptance: accepted"), "{no_shell_formatted}");
    let no_shell_snaps = v2_store.list_by_chat("chat-blast-noshell").await.unwrap();
    assert_eq!(no_shell_snaps.len(), 1);
    assert_eq!(no_shell_snaps[0].acceptance_status, Some(SubagentAcceptanceStatus::Accepted));
    assert!(no_shell_snaps[0].milestones.as_deref().unwrap_or_default().contains(&SubagentMilestoneKind::Verifying));
    drop(record_writer);
}
