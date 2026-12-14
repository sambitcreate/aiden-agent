//! port-of: main/services/subagents/subagent-escalation-v2.test.ts
//!
//! The detach half of "extends depth-1 foreground authority.expiresAt by escalation pause
//! headroom while keeping deadlineMs bounded, and refuses detach while blocked on an escalation":
//! `createSubagentBackgroundBridge({ hasPendingEscalation })` refuses to detach a foreground helper
//! while its question waits and detaches it once the question is answered. The authority half is
//! in `rust/crates/aiden-subagents/tests/parity/subagent_escalation_v2.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagent_tools::background::detach::{
    DetachableForegroundSubagentRun, SubagentBackgroundBridge, SubagentBackgroundDetachInput,
};
use aiden_subagent_tools::background::launch::{
    LiveSubagentWorkspace, ResolvedSubagentModel, ResolvedSubagentModelRuntime, ResolvedSubagentProvider,
};
use aiden_subagent_tools::background::retry_resume::BackgroundRunScope;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentBudgetV2, SubagentCapabilitySetV2, create_subagent_authority_v2,
};
use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus};
use aiden_subagents::escalation_v2::{
    MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS, OpenBlockingEscalationInput, SubagentEscalationBlockingKind,
    SubagentEscalationRegistryV2, SubagentEscalationResolution,
};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole};

/// `makeTestRuntime()`.
fn make_test_runtime() -> ResolvedSubagentModelRuntime {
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
            api: "openai-responses".to_owned(),
            base_url: Some("https://api.openai.com/v1".to_owned()),
            context_window: Some(128_000),
            max_tokens: Some(4_096),
        },
    }
}

fn workspace(dir: &std::path::Path) -> LiveSubagentWorkspace {
    LiveSubagentWorkspace {
        id: "ws-fg-1".to_owned(),
        name: "Test".to_owned(),
        folder_path: Some(dir.to_string_lossy().into_owned()),
        permission: "full".to_owned(),
        managed_worktree: None,
        created_at: 1,
        updated_at: 1,
    }
}

/// ts: extends depth-1 foreground authority.expiresAt by escalation pause headroom while keeping deadlineMs bounded, and refuses detach while blocked on an escalation
#[tokio::test]
async fn refuses_detach_while_blocked_on_an_escalation_and_detaches_once_answered() {
    let now_value: i64 = 1_000_000;
    let root = tempfile::tempdir().unwrap();
    let workspace_dir = root.path().join("workspace");
    std::fs::create_dir_all(&workspace_dir).unwrap();

    let registry = Arc::new(SubagentEscalationRegistryV2::default());
    let opened = registry
        .open_blocking(OpenBlockingEscalationInput {
            run_id: "run-fg-detach".to_owned(),
            chat_id: "chat-fg-1".to_owned(),
            workspace_id: "ws-fg-1".to_owned(),
            role: SubagentRole::Scout,
            label: "Detachable scout".to_owned(),
            execution: SubagentExecutionModeV2::Foreground,
            kind: SubagentEscalationBlockingKind::InterviewRequest,
            summary: "Confirm before detaching?".to_owned(),
            options: None,
            timeout_ms: None,
        })
        .unwrap()
        .expect("accepted");

    let authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "g-detach".to_owned(),
        tree_root_id: "run-fg-detach".to_owned(),
        run_id: "run-fg-detach".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-fg-1".to_owned(),
        chat_id: "chat-fg-1".to_owned(),
        workspace_id: "ws-fg-1".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-1".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Foreground,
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
            deadline_ms: 60_000,
            max_turns: 4,
            max_tool_calls: 8,
            max_output_chars: 8_000,
            max_tokens: 16_000,
            max_launches: 1,
            max_depth: 2,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        expires_at: now_value + 60_000 + MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
    })
    .unwrap();

    let detached_to: Arc<Mutex<Option<String>>> = Arc::default();
    let detached_sink = Arc::clone(&detached_to);
    let detachable = DetachableForegroundSubagentRun {
        run_id: "run-fg-detach".to_owned(),
        group_id: "g-detach".to_owned(),
        authority,
        task: SubagentTaskRequest {
            previous_run_id: None,
            role: SubagentRole::Scout,
            label: "Detachable scout".to_owned(),
            task: "Inspect".to_owned(),
            max_turns: None,
            capabilities: None,
            model: None,
            effort: None,
            worktree: None,
            output_schema: None,
            acceptance: None,
            agent: None,
        },
        runtime: make_test_runtime(),
        thinking_level: "low".to_owned(),
        workspace_root: workspace_dir.to_string_lossy().into_owned(),
        has_allocated_worktree: false,
        worktree_summary: None,
        custom_agent: None,
        agent_refinement: None,
        agent_memory_prompt: None,
        watchdog_controller: None,
        has_upfront_background_grants: false,
        wait_for_result: Arc::new(|_| {
            Box::pin(async {
                SubagentTaskResult {
                    role: SubagentRole::Scout,
                    label: "Detachable scout".to_owned(),
                    status: SubagentTaskStatus::Completed,
                    summary: "Done.".to_owned(),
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
            })
        }),
        steer: None,
        cancel: Arc::new(|_| {}),
        mark_detached: Arc::new(move |next: &str| *detached_sink.lock().unwrap() = Some(next.to_owned())),
    };

    let launched: Arc<Mutex<Option<String>>> = Arc::default();
    let launch_sink = Arc::clone(&launched);
    let pending_registry = Arc::clone(&registry);
    let n = Arc::new(AtomicUsize::new(0));
    let bridge = SubagentBackgroundBridge::new(SubagentBackgroundDetachInput {
        generation_id: "gen-fg-1".to_owned(),
        chat_id: "chat-fg-1".to_owned(),
        workspace: workspace(&workspace_dir),
        owner_document_id: "doc-1".to_owned(),
        get_owner_document_id: None,
        generation_permission: Some("full".to_owned()),
        inherited_ceiling: vec!["read_file".to_owned()],
        lsp_prepass_enabled: None,
        create_watchdog_controller: None,
        detach_foreground_run: Arc::new(move |id| (id == "run-fg-detach").then(|| detachable.clone())),
        has_pending_escalation: Some(Arc::new(move |scope: &BackgroundRunScope, run_id: &str| {
            pending_registry.get_pending_for_run(&scope.chat_id, &scope.workspace_id, run_id).is_some()
        })),
        current_workspace: None,
        validate_workspace: None,
        chat_exists: None,
        worktree_manager: None,
        worktree_record: None,
        detach_runtime_child: None,
        reattach_runtime_child: None,
        launch: Arc::new(move |payload| {
            *launch_sink.lock().unwrap() = Some(payload.prepared.authority.run_id.clone());
            Box::pin(async { Ok(()) })
        }),
        is_background_enabled: Arc::new(|| true),
        is_worktree_enabled: Arc::new(|| true),
        shell_binary: None,
        store_is_v2: false,
        now: Arc::new(move || now_value),
        random_uuid: Arc::new(move || format!("u{}", n.fetch_add(1, Ordering::SeqCst))),
    });

    let refused = bridge.detach_run("run-fg-detach").await.expect_err("refused while the question waits");
    assert!(refused.to_lowercase().contains("waiting for your answer"), "{refused}");
    assert_eq!(*detached_to.lock().unwrap(), None);
    assert_eq!(*launched.lock().unwrap(), None);

    let answered = registry
        .answer_human("chat-fg-1", "ws-fg-1", "run-fg-detach", &opened.view.escalation_id, "Confirmed")
        .expect("resolved");
    assert_eq!(answered.escalation_id, opened.view.escalation_id);
    assert!(matches!(opened.wait.await.unwrap(), SubagentEscalationResolution::Answered { .. }));

    let detached = bridge.detach_run("run-fg-detach").await.expect("detached once answered");
    assert!(!detached.snapshot.run_id.is_empty());
    assert_eq!(detached_to.lock().unwrap().as_deref(), Some(detached.snapshot.run_id.as_str()));
    assert_eq!(launched.lock().unwrap().as_deref(), Some(detached.snapshot.run_id.as_str()));
}
