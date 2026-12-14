//! port-of: main/services/subagents/subagent-worktree-and-hybrid-approvals.test.ts

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_approvals::gate::GateAccess;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::contracts::{
    ParseSubagentToolRequestOptions, SubagentWorktreeModeRequest, parse_subagent_tool_request,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentWorktreeDisposition, SubagentWorktreeSummary,
    parse_subagent_run_snapshot_v2, project_subagent_run_snapshot_to_v1,
};
use aiden_subagents::worktree_hybrid::{
    BoxFuture, CreatedSubagentWorktree, DecideWorktreeIsolationInput, SubagentWorktreeBackend,
    SubagentWorktreeDiffSummary, SubagentWorktreeManager, WorktreeIsolationAction, decide_subagent_worktree_isolation,
    prepare_hybrid_background_run_grants, safe_subagent_worktree_branch, wrap_background_needs_attention_approval,
};
use serde_json::json;

fn make_authority(run_id: &str) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: format!("grant-{run_id}"),
        tree_root_id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-wt-1".to_owned(),
        chat_id: "chat-wt".to_owned(),
        workspace_id: "ws-wt".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-wt".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Background,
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
        expires_at: 9_999_999_999_999,
    })
    .expect("authority")
}

struct FakeWorktreeBackend {
    diff: SubagentWorktreeDiffSummary,
    removed: Arc<Mutex<Vec<String>>>,
}

impl SubagentWorktreeBackend for FakeWorktreeBackend {
    fn create_worktree<'a>(
        &'a self,
        _parent_workspace_id: &'a str,
        branch: &'a str,
    ) -> BoxFuture<'a, Result<CreatedSubagentWorktree, String>> {
        let branch = branch.to_owned();
        Box::pin(async move {
            Ok(CreatedSubagentWorktree {
                workspace_id: format!("wt-ws-{branch}"),
                folder_path: PathBuf::from(format!("/tmp/wt/{branch}")),
                branch,
                base_branch: "main".to_owned(),
            })
        })
    }
    fn inspect_diff<'a>(
        &'a self,
        _worktree_path: &'a std::path::Path,
        _base_branch: &'a str,
    ) -> BoxFuture<'a, Result<SubagentWorktreeDiffSummary, String>> {
        let diff = self.diff.clone();
        Box::pin(async move { Ok(diff) })
    }
    fn remove_worktree<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let id = workspace_id.to_owned();
        let removed = self.removed.clone();
        Box::pin(async move {
            removed.lock().unwrap().push(id);
            Ok(())
        })
    }
}

// Rust-only check of the condensed `worktree_hybrid` policy helper. The TS D4 matrix and the
// foreground supervisor auto-isolation case are 1:1 in
// rust/crates/aiden-subagent-tools/tests/parity/subagent_worktree_manager.rs.
#[test]
fn d4_auto_isolation_matrix_and_request_validation() {
    // Background writer in Git repo auto-isolates
    let bg = decide_subagent_worktree_isolation(DecideWorktreeIsolationInput {
        requested: None,
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: false,
        sibling_writer_count: 1,
        worktree_enabled: true,
        is_git_repo: true,
    });
    assert_eq!(bg.action, WorktreeIsolationAction::Isolate);

    // Single foreground writer shares workspace
    let fg1 = decide_subagent_worktree_isolation(DecideWorktreeIsolationInput {
        requested: None,
        execution: SubagentExecutionModeV2::Foreground,
        workspace_write: true,
        shell: false,
        sibling_writer_count: 1,
        worktree_enabled: true,
        is_git_repo: true,
    });
    assert_eq!(fg1.action, WorktreeIsolationAction::Share);

    // 2+ concurrent foreground writers auto-isolate
    let fg2 = decide_subagent_worktree_isolation(DecideWorktreeIsolationInput {
        requested: None,
        execution: SubagentExecutionModeV2::Foreground,
        workspace_write: true,
        shell: false,
        sibling_writer_count: 2,
        worktree_enabled: true,
        is_git_repo: true,
    });
    assert_eq!(fg2.action, WorktreeIsolationAction::Isolate);

    // Non-Git auto falls back to shared with warning flag
    let non_git = decide_subagent_worktree_isolation(DecideWorktreeIsolationInput {
        requested: Some(SubagentWorktreeModeRequest::Auto),
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: false,
        sibling_writer_count: 1,
        worktree_enabled: true,
        is_git_repo: false,
    });
    assert_eq!(non_git.action, WorktreeIsolationAction::Share);
    assert!(non_git.fallback_to_shared);

    // Explicit isolated when disabled or non-Git fails closed
    let fail_flag = decide_subagent_worktree_isolation(DecideWorktreeIsolationInput {
        requested: Some(SubagentWorktreeModeRequest::Isolated),
        execution: SubagentExecutionModeV2::Foreground,
        workspace_write: true,
        shell: false,
        sibling_writer_count: 1,
        worktree_enabled: false,
        is_git_repo: true,
    });
    assert_eq!(fail_flag.action, WorktreeIsolationAction::FailClosed);

    // Request parsing validates worktree mode strictly
    assert!(
        parse_subagent_tool_request(
            &json!({ "tasks": [{ "role": "implementer", "label": "W", "task": "Edit", "worktree": { "mode": "bogus" } }] }),
            &ParseSubagentToolRequestOptions::default()
        )
        .is_err()
    );
    assert!(safe_subagent_worktree_branch("Fix auth bug", "run-12345678").starts_with("aiden/subagent/"));
}

/// ts: parseSubagentToolRequest validates optional worktree mode strictly
#[test]
fn parse_subagent_tool_request_validates_optional_worktree_mode_strictly() {
    let opts = ParseSubagentToolRequestOptions::default();
    let valid = parse_subagent_tool_request(
        &json!({ "tasks": [{
            "role": "implementer",
            "label": "Refactor",
            "task": "Refactor helper",
            "worktree": { "mode": "isolated" }
        }] }),
        &opts,
    )
    .expect("isolated worktree request parses");
    assert_eq!(valid.tasks[0].worktree.as_ref().map(|w| w.mode), Some(SubagentWorktreeModeRequest::Isolated));

    let unsafe_mode = parse_subagent_tool_request(
        &json!({ "tasks": [{
            "role": "implementer",
            "label": "Refactor",
            "task": "Refactor helper",
            "worktree": { "mode": "unsafe" }
        }] }),
        &opts,
    )
    .expect_err("unknown worktree mode is rejected");
    assert!(unsafe_mode.to_lowercase().contains("worktree"), "{unsafe_mode}");

    let extra_path = parse_subagent_tool_request(
        &json!({ "tasks": [{
            "role": "implementer",
            "label": "Refactor",
            "task": "Refactor helper",
            "worktree": { "mode": "auto", "path": "/tmp/escape" }
        }] }),
        &opts,
    )
    .expect_err("a worktree path is rejected");
    assert!(extra_path.to_lowercase().contains("worktree"), "{extra_path}");
}

// Rust-only check of the condensed `worktree_hybrid` manager over a fake backend. The real-Git
// manager, protected-path, and background-runtime cases are 1:1 in
// rust/crates/aiden-subagent-tools/tests/parity/subagent_worktree_manager.rs.
#[tokio::test]
async fn worktree_manager_clean_auto_remove_dirty_retention_and_discard() {
    // Clean worktree auto-removes
    let removed_clean = Arc::new(Mutex::new(Vec::new()));
    let mgr_clean = SubagentWorktreeManager::new(Arc::new(FakeWorktreeBackend {
        diff: SubagentWorktreeDiffSummary { changed_files: 0, commits_ahead: 0 },
        removed: removed_clean.clone(),
    }));
    mgr_clean.provision("run-clean", "ws-parent", "Quick check").await.expect("provision");
    let sum_clean = mgr_clean.finalize_run("run-clean").await.expect("finalize").expect("some");
    assert_eq!(sum_clean.disposition, SubagentWorktreeDisposition::Cleaned);
    assert_eq!(removed_clean.lock().unwrap().len(), 1);
    assert_eq!(mgr_clean.tracked_count().await, 0);

    // Dirty worktree is retained until explicit discard
    let removed_dirty = Arc::new(Mutex::new(Vec::new()));
    let mgr_dirty = SubagentWorktreeManager::new(Arc::new(FakeWorktreeBackend {
        diff: SubagentWorktreeDiffSummary { changed_files: 3, commits_ahead: 0 },
        removed: removed_dirty.clone(),
    }));
    mgr_dirty.provision("run-dirty", "ws-parent", "Implement feature").await.expect("provision");
    let sum_dirty = mgr_dirty.finalize_run("run-dirty").await.expect("finalize").expect("some");
    assert_eq!(sum_dirty.disposition, SubagentWorktreeDisposition::RetainedDirty);
    assert_eq!(sum_dirty.changed_file_count, 3);
    assert!(removed_dirty.lock().unwrap().is_empty());
    assert!(mgr_dirty.discard_run("run-dirty").await.expect("discard"));
    assert_eq!(removed_dirty.lock().unwrap().len(), 1);

    // V1 rollback drops worktree_summary cleanly
    let v2 = parse_subagent_run_snapshot_v2(&json!({
        "version": 2,
        "runId": "run-dirty",
        "groupId": "group-1",
        "generationId": "gen-1",
        "childId": "child-1",
        "chatId": "chat-1",
        "workspaceId": "ws-1",
        "revision": 2,
        "role": "implementer",
        "label": "Dirty",
        "taskPreview": "Edit",
        "state": "completed",
        "startedAt": 1,
        "updatedAt": 2,
        "finishedAt": 2,
        "modelId": "model-1",
        "turns": 1,
        "tools": 1,
        "tokens": 10,
        "warnings": [],
        "depth": 1,
        "execution": "background",
        "context": "fresh",
        "authorityRevision": 1,
        "worktreeSummary": SubagentWorktreeSummary {
            branch: sum_dirty.branch,
            disposition: SubagentWorktreeDisposition::RetainedDirty,
            changed_file_count: 3,
            ahead_commit_count: 0,
            changed_files: vec!["src/app.ts".to_owned()],
            truncated: None,
            stat_line: None,
        }
    }))
    .expect("valid v2");
    let v1 = project_subagent_run_snapshot_to_v1(&v2);
    assert_eq!(v1.version, 1);
}

// Rust-only check of the condensed `worktree_hybrid` grant helpers. The TS D3 cases are 1:1
// below (mid-run needs_attention) and in
// rust/crates/aiden-subagent-tools/tests/parity/subagent_worktree_manager.rs (hybrid grants).
#[tokio::test]
async fn d3_hybrid_background_grants_and_needs_attention_wrapper() {
    let auth = make_authority("run-hybrid");

    // Full mode mints zero-prompt active grants for both lanes
    let mut prompts = 0usize;
    let full = prepare_hybrid_background_run_grants(&auth, "full", |_lane| {
        prompts += 1;
        async { false }
    })
    .await;
    assert_eq!(prompts, 0);
    assert!(full.pre_approved_write);
    assert!(full.pre_approved_shell);
    assert!(full.workspace_write.as_ref().unwrap().valid(&auth, GateAccess::Full));

    // Ask mode separates write and shell lanes without cross-lane fallback
    let ask = prepare_hybrid_background_run_grants(&auth, "ask", |lane| {
        let allow = lane == "workspace_write";
        async move { allow }
    })
    .await;
    assert!(ask.pre_approved_write);
    assert!(!ask.pre_approved_shell);
    assert!(ask.workspace_write.as_ref().unwrap().valid(&auth, GateAccess::Ask));
    assert!(!ask.shell.as_ref().unwrap().valid(&auth, GateAccess::Ask));

    // wrap_background_needs_attention_approval always runs exit even on error/deny
    let exited = Arc::new(Mutex::new(Vec::new()));
    let ex1 = exited.clone();
    let res = wrap_background_needs_attention_approval(
        "Approve command?",
        |_| async { Ok(()) },
        || async { Err("aborted".to_owned()) },
        move |approved| {
            ex1.lock().unwrap().push(approved);
            async {}
        },
    )
    .await;
    assert!(res.is_err());
    assert_eq!(*exited.lock().unwrap(), vec![false]);
}

/// ts: wrapBackgroundNeedsAttentionApproval settles immediately when callerSignal aborts a hanging requestApproval
#[tokio::test]
async fn wrap_background_needs_attention_approval_settles_immediately_when_caller_signal_aborts_a_hanging_request_approval()
 {
    use aiden_subagents::hybrid_approvals::{
        WrapBackgroundNeedsAttentionApprovalInput, wrap_background_needs_attention_approval as wrap_v2,
    };
    use tokio_util::sync::CancellationToken;

    let caller = CancellationToken::new();
    let transitions: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let (t1, t2) = (Arc::clone(&transitions), Arc::clone(&transitions));
    let wrapped = wrap_v2::<String>(WrapBackgroundNeedsAttentionApprovalInput {
        timeout_ms: Some(60_000.0),
        request_approval: Arc::new(|_descriptor, _signal, _owner| Box::pin(std::future::pending())),
        on_needs_attention: Arc::new(move |_activity| {
            let t1 = Arc::clone(&t1);
            Box::pin(async move {
                t1.lock().unwrap().push("waiting");
                Ok(())
            })
        }),
        on_resumed: Arc::new(move || {
            let t2 = Arc::clone(&t2);
            Box::pin(async move {
                t2.lock().unwrap().push("resumed");
            })
        }),
        without_inference_lease: None,
        pause_deadline: None,
        resume_deadline: None,
        summary_of: Arc::new(|d: &String| Some(d.clone())),
    });

    let started_at = tokio::time::Instant::now();
    let pending = tokio::spawn(wrapped("Edit README.md".to_owned(), Some(caller.clone()), "doc-1".to_owned()));
    // Let onWaiting settle, then abort callerSignal while requestApproval remains hung.
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    caller.cancel();
    let allowed = pending.await.unwrap().unwrap();
    let elapsed = started_at.elapsed();

    assert!(!allowed);
    assert!(elapsed < std::time::Duration::from_millis(2_000), "expected immediate abort settlement, took {elapsed:?}");
    assert_eq!(*transitions.lock().unwrap(), vec!["waiting"]);
}

/// `makeSnapshotV2(overrides)`.
fn make_snapshot_v2(worktree_summary: &serde_json::Value) -> serde_json::Value {
    json!({
        "version": 2,
        "runId": "run-bg-wt-1",
        "groupId": "group-wt-1",
        "generationId": "gen-wt-1",
        "childId": "child-wt-1",
        "chatId": "chat-wt-1",
        "workspaceId": "ws-wt-1",
        "revision": 2,
        "role": "implementer",
        "label": "Isolated implementer",
        "taskPreview": "Update README",
        "state": "completed",
        "startedAt": 1_000,
        "updatedAt": 2_000,
        "finishedAt": 2_000,
        "modelId": "model-test",
        "turns": 1,
        "tools": 2,
        "tokens": 500,
        "warnings": [],
        "depth": 1,
        "execution": "background",
        "context": "fresh",
        "authorityRevision": 1,
        "worktreeSummary": worktree_summary,
    })
}

/// ts: SubagentWorktreeSummary parser rejects unsafe host paths and V1 rollback adapter drops worktreeSummary cleanly
#[test]
fn subagent_worktree_summary_parser_rejects_unsafe_host_paths_and_v1_rollback_adapter_drops_worktree_summary_cleanly() {
    use aiden_subagents::management_v2::parse_subagent_worktree_summary;
    use aiden_subagents::wire::adapt_subagent_run_snapshot_v2_to_v1;

    let valid_json = json!({
        "branch": "aiden/subagent-123",
        "disposition": "retained_dirty",
        "changedFileCount": 2,
        "aheadCommitCount": 1,
        "changedFiles": ["docs/a.md", "docs/b.md"],
        "statLine": "2 files changed, 10 insertions(+)",
    });
    let valid = parse_subagent_worktree_summary(&valid_json).expect("valid summary");
    assert_eq!(valid.branch, "aiden/subagent-123");

    // Reject unsafe inputs
    let with = |key: &str, value: serde_json::Value| {
        let mut v = valid_json.clone();
        v[key] = value;
        parse_subagent_worktree_summary(&v)
    };
    assert_eq!(with("branch", json!("-flag")), None);
    assert_eq!(with("changedFiles", json!(["/etc/passwd"])), None);
    assert_eq!(with("changedFiles", json!(["../secret.txt"])), None);
    assert_eq!(with("changedFiles", json!(["C:\\temp\\a.txt"])), None);
    assert_eq!(with("worktreePath", json!("/Users/alice/repo")), None);

    // V2 snapshot round-trips worktreeSummary; V1 rollback drops it cleanly
    let parsed_v2 = parse_subagent_run_snapshot_v2(&make_snapshot_v2(&valid_json)).expect("valid v2");
    assert_eq!(parsed_v2.worktree_summary.as_ref(), Some(&valid));

    let v1 = adapt_subagent_run_snapshot_v2_to_v1(&parsed_v2).expect("v1 adapter");
    let v1_json = serde_json::to_value(&v1).unwrap();
    assert!(v1_json.get("worktreeSummary").is_none(), "{v1_json}");
}

/// A `ToolApprovalPrompt` descriptor for the needs-attention wrapper.
struct PromptDescriptor {
    summary: String,
}

/// ts: D3 mid-run needs_attention pauses child deadline, yields local inference slot via withoutInferenceLease, honors 30m window, and aborts immediately on signal
#[tokio::test]
async fn d3_mid_run_needs_attention_pauses_child_deadline_yields_local_inference_slot_via_without_inference_lease_honors_30m_window_and_aborts_immediately_on_signal()
 {
    use aiden_subagents::approval_v2::SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS;
    use aiden_subagents::hybrid_approvals::{
        BoolFuture, WrapBackgroundNeedsAttentionApprovalInput, wrap_background_needs_attention_approval as wrap_v2,
    };
    use aiden_subagents::nesting_core::{
        SubagentDeploymentLane, SubagentLaneConcurrencyConfig, SubagentLaneConcurrencyGate, SubagentLaneLease,
    };
    use tokio_util::sync::CancellationToken;

    assert_eq!(SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS, 30 * 60_000);

    let gate = Arc::new(
        SubagentLaneConcurrencyGate::new(SubagentLaneConcurrencyConfig { hosted: 2, local: 1, background_hosted: 2 })
            .unwrap(),
    );
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (resolve_prompt, prompt) = tokio::sync::oneshot::channel::<bool>();
    let prompt = Arc::new(tokio::sync::Mutex::new(Some(prompt)));

    // Acquire the single local inference slot for our background child
    let bg_lease: Arc<Mutex<Option<SubagentLaneLease>>> = Arc::new(Mutex::new(Some(
        gate.acquire(SubagentDeploymentLane::Local, SubagentExecutionModeV2::Background).await.unwrap(),
    )));
    let (lease_gate, lease_slot) = (Arc::clone(&gate), Arc::clone(&bg_lease));
    let without_inference_lease = Arc::new(move |operation: BoolFuture| -> BoolFuture {
        let (gate, slot) = (Arc::clone(&lease_gate), Arc::clone(&lease_slot));
        Box::pin(async move {
            drop(slot.lock().unwrap().take());
            let result = operation.await;
            let lease = gate.acquire(SubagentDeploymentLane::Local, SubagentExecutionModeV2::Background).await.unwrap();
            *slot.lock().unwrap() = Some(lease);
            result
        })
    });
    let push = |events: &Arc<Mutex<Vec<String>>>| {
        let events = Arc::clone(events);
        move |event: String| events.lock().unwrap().push(event)
    };
    let (enter, exit, pause, resume) = (push(&events), push(&events), push(&events), push(&events));
    let wrapped = wrap_v2::<PromptDescriptor>(WrapBackgroundNeedsAttentionApprovalInput {
        on_needs_attention: Arc::new(move |activity| {
            enter(format!("enter:{activity}"));
            Box::pin(async { Ok(()) })
        }),
        on_resumed: Arc::new(move || {
            exit("exit".to_owned());
            Box::pin(async {})
        }),
        pause_deadline: Some(Arc::new(move || pause("pause".to_owned()))),
        resume_deadline: Some(Arc::new(move || resume("resume".to_owned()))),
        without_inference_lease: Some(without_inference_lease),
        request_approval: Arc::new(move |_descriptor, _signal, _owner| {
            let prompt = Arc::clone(&prompt);
            Box::pin(async move {
                let rx = prompt.lock().await.take().expect("one prompt");
                Ok(rx.await.unwrap_or(false))
            })
        }),
        timeout_ms: Some(5_000.0),
        summary_of: Arc::new(|d: &PromptDescriptor| Some(d.summary.clone())),
    });

    let approval = tokio::spawn(wrapped(
        PromptDescriptor { summary: "Approve web search for docs.example.com".to_owned() },
        None,
        "doc-1".to_owned(),
    ));

    // Wait briefly so withoutInferenceLease has released the local slot
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;

    // A concurrent foreground local child MUST acquire the local slot without deadlock!
    let fg_lease = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        gate.acquire(SubagentDeploymentLane::Local, SubagentExecutionModeV2::Foreground),
    )
    .await
    .expect("foreground acquires the yielded local slot")
    .unwrap();
    events.lock().unwrap().push("fg_acquired_local".to_owned());
    drop(fg_lease);

    // Now answer the approval and confirm resume + state restoration
    resolve_prompt.send(true).unwrap();
    let result = approval.await.unwrap().unwrap();
    assert!(result);
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            "enter:Waiting for approval: Approve web search for docs.example.com".to_owned(),
            "pause".to_owned(),
            "fg_acquired_local".to_owned(),
            "resume".to_owned(),
            "exit".to_owned(),
        ]
    );
    drop(bg_lease.lock().unwrap().take());

    // Immediate abort on Stop/chatDeleted/shutdown signal
    let controller = CancellationToken::new();
    let abort_events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (enter, exit, pause, resume) =
        (push(&abort_events), push(&abort_events), push(&abort_events), push(&abort_events));
    let wrapped_abort = wrap_v2::<PromptDescriptor>(WrapBackgroundNeedsAttentionApprovalInput {
        on_needs_attention: Arc::new(move |_| {
            enter("enter".to_owned());
            Box::pin(async { Ok(()) })
        }),
        on_resumed: Arc::new(move || {
            exit("exit".to_owned());
            Box::pin(async {})
        }),
        pause_deadline: Some(Arc::new(move || pause("pause".to_owned()))),
        resume_deadline: Some(Arc::new(move || resume("resume".to_owned()))),
        without_inference_lease: None,
        timeout_ms: Some(60_000.0),
        request_approval: Arc::new(|_descriptor, signal, _owner| {
            Box::pin(async move {
                if let Some(signal) = signal {
                    signal.cancelled().await;
                }
                Ok(false)
            })
        }),
        summary_of: Arc::new(|d: &PromptDescriptor| Some(d.summary.clone())),
    });
    let aborted = tokio::spawn(wrapped_abort(
        PromptDescriptor { summary: "Approve MCP mutation".to_owned() },
        Some(controller.clone()),
        "doc-1".to_owned(),
    ));
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    controller.cancel();
    let aborted_result = aborted.await.unwrap().unwrap();
    assert!(!aborted_result);
    // Aborted wait resumes deadline cleanup without flashing state back to running
    assert_eq!(*abort_events.lock().unwrap(), vec!["enter".to_owned(), "pause".to_owned(), "resume".to_owned()]);
}
