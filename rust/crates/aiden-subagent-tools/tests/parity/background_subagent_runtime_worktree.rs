//! port-of: main/services/subagents/background-subagent-runtime.test.ts
//!
//! The worktree-ownership case of `background-subagent-runtime.test.ts`: discard and diff go
//! through the production `background::worktree_control` (TS runtime-core `manageForChat`
//! discard_worktree / `readWorktreeDiff`) over the real `BackgroundSubagentLifecycleV2`, as the
//! desktop helper chat calls them for a background run.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_subagent_tools::background::worktree_control::{
    BackgroundWorktreeManagerPort, BackgroundWorktreeRecordView, BackgroundWorktreeScope, discard_background_worktree,
    read_background_worktree_diff,
};
use aiden_subagent_tools::worktree_manager::SubagentWorktreeDiff;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::{
    BackgroundLifecycleHooks, BackgroundSubagentLifecycleV2, BackgroundSubagentStorePort, MemoryBackgroundSubagentStore,
};
use aiden_subagents::run_store_v2::{
    BackgroundSubagentEventKindV2, BackgroundSubagentEventV2, BackgroundSubagentManifestV2, BackgroundSubagentRunV2,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
    SubagentWorktreeDisposition, SubagentWorktreeSummary,
};
use futures_util::future::BoxFuture;

fn make_authority(run_id: &str) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: format!("grant-{run_id}"),
        tree_root_id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 2,
        generation_id: format!("gen-{run_id}"),
        chat_id: "chat-wt-iso".to_owned(),
        workspace_id: "ws-wt-iso".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-before-reload".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "low".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 30_000,
            max_turns: 8,
            max_tool_calls: 32,
            max_output_chars: 64_000,
            max_tokens: 64_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        expires_at: 99_000_000_000,
    })
    .expect("authority")
}

fn make_snapshot(
    auth: &SubagentAuthorityV2,
    updated_at: i64,
    summary: SubagentWorktreeSummary,
) -> SubagentRunSnapshotV2 {
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: auth.run_id.clone(),
        group_id: format!("group-{}", auth.run_id),
        generation_id: auth.generation_id.clone(),
        child_id: format!("child-{}", auth.run_id),
        chat_id: auth.chat_id.clone(),
        workspace_id: auth.workspace_id.clone(),
        revision: 3,
        role: SubagentRole::Scout,
        label: "Background scout".to_owned(),
        task_preview: "Inspect code".to_owned(),
        state: SubagentRunStateV2::Completed,
        activity: None,
        started_at: 10,
        updated_at,
        finished_at: Some(updated_at),
        model_id: "test-model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 0,
        tools: 0,
        tokens: 0,
        milestones: None,
        projection_notices: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        parent_run_id: None,
        retry_of_run_id: None,
        depth: 1,
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        authority_revision: auth.authority_revision,
        worktree_summary: Some(summary),
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

fn run(
    auth: SubagentAuthorityV2,
    snapshot: SubagentRunSnapshotV2,
    worktree_owner_run_id: Option<&str>,
) -> BackgroundSubagentRunV2 {
    BackgroundSubagentRunV2 {
        version: 2,
        manifest: BackgroundSubagentManifestV2 {
            version: 2,
            execution: SubagentExecutionModeV2::Background,
            context: SubagentContextModeV2::Fresh,
            reusable_authority: false,
            accepted_at: 200,
            task: "Resumed check".to_owned(),
            authority: auth,
            output_schema_digest: None,
            acceptance_policy_digest: None,
            custom_agent_name: None,
            custom_agent_digest: None,
        },
        snapshot,
        events: vec![BackgroundSubagentEventV2 {
            sequence: 1,
            at: 200,
            kind: BackgroundSubagentEventKindV2::Accepted,
            state: SubagentRunStateV2::Queued,
        }],
        steering: Vec::new(),
        wait_count: 0,
        waited_ms: 0,
        group_id: None,
        resumed_from_run_id: Some("run-ancestor-wt".to_owned()),
        worktree_owner_run_id: worktree_owner_run_id.map(str::to_owned),
        structured_output_status: None,
        acceptance_status: None,
        terminal_report: None,
        report_truncated: None,
        notice_delivered: None,
    }
}

fn summary(branch: &str, disposition: SubagentWorktreeDisposition, files: &[&str]) -> SubagentWorktreeSummary {
    SubagentWorktreeSummary {
        branch: branch.to_owned(),
        disposition,
        changed_file_count: files.len() as u32,
        ahead_commit_count: 0,
        changed_files: files.iter().map(|f| (*f).to_owned()).collect(),
        stat_line: None,
        truncated: None,
    }
}

/// TS `fakeWorktreeManager`: only the ancestor run owns a record.
struct FakeWorktreeManager {
    ancestor_discarded: Arc<AtomicBool>,
}

impl BackgroundWorktreeManagerPort for FakeWorktreeManager {
    fn get_record<'a>(
        &'a self,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<BackgroundWorktreeRecordView>, String>> {
        Box::pin(async move {
            Ok((run_id == "run-ancestor-wt").then(|| BackgroundWorktreeRecordView {
                chat_id: "chat-wt-iso".to_owned(),
                workspace_id: "ws-wt-iso".to_owned(),
                branch: "aiden/subagent-ancestor".to_owned(),
            }))
        })
    }

    fn read_worktree_diff<'a>(
        &'a self,
        run_id: &'a str,
        _chat_id: &'a str,
        _workspace_id: &'a str,
    ) -> BoxFuture<'a, Result<SubagentWorktreeDiff, String>> {
        Box::pin(async move {
            Ok(SubagentWorktreeDiff {
                summary: summary("aiden/subagent-ancestor", SubagentWorktreeDisposition::RetainedDirty, &["src/a.ts"]),
                diff: format!("diff for {run_id}"),
                truncated: false,
            })
        })
    }

    fn discard_worktree<'a>(
        &'a self,
        run_id: &'a str,
        _chat_id: &'a str,
        _workspace_id: &'a str,
        confirmed: bool,
    ) -> BoxFuture<'a, Result<SubagentWorktreeSummary, String>> {
        Box::pin(async move {
            assert!(confirmed);
            if run_id == "run-ancestor-wt" {
                self.ancestor_discarded.store(true, Ordering::SeqCst);
            }
            Ok(summary("aiden/subagent-ancestor", SubagentWorktreeDisposition::Discarded, &[]))
        })
    }
}

/// ts: resumed background runs cannot read or discard an ancestor run's retained worktree, while explicit detach worktreeOwnerRunId is scoped
#[tokio::test]
async fn resumed_background_runs_cannot_read_or_discard_ancestor_worktree_while_explicit_detach_owner_is_scoped() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lifecycle = BackgroundSubagentLifecycleV2::new(
        Arc::clone(&store) as Arc<dyn BackgroundSubagentStorePort>,
        BackgroundLifecycleHooks::default(),
        None,
    );
    let ancestor_discarded = Arc::new(AtomicBool::new(false));
    let manager = FakeWorktreeManager { ancestor_discarded: Arc::clone(&ancestor_discarded) };
    let scope = BackgroundWorktreeScope { chat_id: "chat-wt-iso".to_owned(), workspace_id: "ws-wt-iso".to_owned() };

    // Resumed run B has resumedFromRunId="run-ancestor-wt" and a cleaned worktreeSummary,
    // but NO worktreeOwnerRunId -> must NEVER read or destroy ancestor's retained worktree.
    let resumed_auth = make_authority("run-resumed-b");
    let resumed_snapshot = make_snapshot(
        &resumed_auth,
        400,
        summary("aiden/subagent-resumed-b", SubagentWorktreeDisposition::Cleaned, &[]),
    );
    assert!(store.put(run(resumed_auth, resumed_snapshot, None), None).await.unwrap());

    let err = discard_background_worktree(&lifecycle, &manager, &scope, "run-resumed-b", true).await.unwrap_err();
    assert!(err.contains("No managed worktree is owned"), "{err}");
    assert!(!ancestor_discarded.load(Ordering::SeqCst), "ancestor worktree must remain intact");

    let diff_target = read_background_worktree_diff(&lifecycle, &manager, &scope, "run-resumed-b").await.unwrap();
    assert_eq!(diff_target.diff, "diff for run-resumed-b", "resumed run must not fall back to ancestor worktree");

    // Explicitly detached run C carries worktreeOwnerRunId="run-ancestor-wt" with matching branch -> allowed.
    let detached_auth = make_authority("run-detached-c");
    let detached_snapshot = make_snapshot(
        &detached_auth,
        500,
        summary("aiden/subagent-ancestor", SubagentWorktreeDisposition::RetainedDirty, &["src/a.ts"]),
    );
    assert!(store.put(run(detached_auth, detached_snapshot, Some("run-ancestor-wt")), None).await.unwrap());

    let detached_diff = read_background_worktree_diff(&lifecycle, &manager, &scope, "run-detached-c").await.unwrap();
    assert_eq!(detached_diff.diff, "diff for run-ancestor-wt");
    let (snapshot, worktree_summary) =
        discard_background_worktree(&lifecycle, &manager, &scope, "run-detached-c", true).await.unwrap();
    // TS `discardResult.action === "discard_worktree"`: the run records the discarded summary.
    assert_eq!(worktree_summary.disposition, SubagentWorktreeDisposition::Discarded);
    assert_eq!(snapshot.worktree_summary.map(|s| s.disposition), Some(SubagentWorktreeDisposition::Discarded));
    assert!(ancestor_discarded.load(Ordering::SeqCst));
}
