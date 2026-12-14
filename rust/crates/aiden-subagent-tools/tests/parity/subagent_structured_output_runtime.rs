//! port-of: main/services/subagents/subagent-structured-output.test.ts
//!
//! The retry/resume and foreground -> background detach half of TS "persists digest-only metadata
//! in V2 manifests (foreground & background), keeps legacy manifests readable, and propagates
//! through notices, detach, and retry/resume fail-closed". The manifest, foreground persistence,
//! background runtime and notice half lives in aiden-subagents parity
//! `subagent_structured_output.rs`; the adapters this half drives live in this crate.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagent_tools::background::launch::{
    BackgroundSubagentLaunchInputV2, LiveSubagentWorkspace, ResolvedSubagentModel, ResolvedSubagentModelRuntime,
    ResolvedSubagentProvider,
};
use aiden_subagent_tools::background::retry_resume::{
    BackgroundRetryChatRecord, BackgroundRetryResumeDependencies, BackgroundRunScope,
    create_background_retry_resume_adapter,
};
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::BackgroundOutputSchemaMemory;
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use aiden_subagents::structured_output::subagent_output_schema_digest;
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};
use serde_json::{Value, json};

fn verdict_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["verdict", "issues"],
        "properties": {
            "verdict": { "type": "string", "enum": ["approve", "reject"] },
            "issues": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["file", "message"],
                    "properties": { "file": { "type": "string" }, "message": { "type": "string" } }
                }
            }
        }
    })
}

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

fn counter_uuid() -> Arc<dyn Fn() -> String + Send + Sync> {
    let n = Arc::new(AtomicUsize::new(0));
    Arc::new(move || format!("u{}", n.fetch_add(1, Ordering::SeqCst)))
}

fn workspace(dir: &std::path::Path) -> LiveSubagentWorkspace {
    LiveSubagentWorkspace {
        id: "ws-1".to_owned(),
        name: "Repo".to_owned(),
        folder_path: Some(dir.to_string_lossy().into_owned()),
        permission: "full".to_owned(),
        managed_worktree: None,
        created_at: 1_000,
        updated_at: 1_000,
    }
}

fn make_authority(run_id: &str, execution: SubagentExecutionModeV2, web: bool) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: format!("grant-{run_id}"),
        tree_root_id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-1".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "low".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 60_000,
            max_turns: 24,
            max_tool_calls: 32,
            max_output_chars: 32_000,
            max_tokens: 128_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 4,
        },
        expires_at: 600_000,
    })
    .expect("authority")
}

/// The completed background structured-output run `run-bg-so-1` (digest-only manifest), with the
/// default read-only authority TS swaps in for the retry (`makeAuthority({ runId })`).
fn completed_structured_run(digest: &str) -> BackgroundSubagentRunV2 {
    let authority = make_authority("run-bg-so-1", SubagentExecutionModeV2::Background, false);
    serde_json::from_value(json!({
        "version": 2,
        "manifest": {
            "version": 2,
            "execution": "background",
            "context": "fresh",
            "reusableAuthority": false,
            "acceptedAt": 1000,
            "task": "Audit diff",
            "authority": authority,
            "outputSchemaDigest": digest,
        },
        "snapshot": {
            "version": 2,
            "runId": "run-bg-so-1",
            "groupId": "group-bg-so",
            "generationId": "gen-1",
            "childId": "child-1",
            "chatId": "chat-1",
            "workspaceId": "ws-1",
            "depth": 1,
            "execution": "background",
            "context": "fresh",
            "authorityRevision": 1,
            "role": "reviewer",
            "label": "Schema Reviewer",
            "taskPreview": "Audit diff",
            "state": "completed",
            "modelId": "gpt-4.1-mini",
            "startedAt": 1000,
            "updatedAt": 2000,
            "finishedAt": 2000,
            "revision": 2,
            "turns": 1,
            "tools": 0,
            "tokens": 100,
            "milestones": [],
            "warnings": [],
        },
        "events": [
            { "sequence": 1, "at": 1000, "kind": "accepted", "state": "queued" },
            { "sequence": 2, "at": 2000, "kind": "transition", "state": "completed" },
        ],
        "steering": [],
        "waitCount": 0,
        "waitedMs": 0,
        "structuredOutputStatus": "valid",
        "terminalReport": "Audit finished cleanly.",
    }))
    .expect("valid background run")
}

type Resolver = Option<Arc<dyn Fn(&str, &BackgroundRunScope) -> Option<Value> + Send + Sync>>;

fn retry_dependencies(
    workspace_dir: &std::path::Path,
    resolve_output_schema: Resolver,
    launched: Arc<Mutex<Vec<BackgroundSubagentLaunchInputV2>>>,
) -> BackgroundRetryResumeDependencies {
    let ws = workspace(workspace_dir);
    BackgroundRetryResumeDependencies {
        get_chat: Arc::new(|_| {
            Box::pin(async {
                Some(BackgroundRetryChatRecord {
                    id: "chat-1".to_owned(),
                    workspace_id: Some("ws-1".to_owned()),
                    provider_id: Some("openai".to_owned()),
                    model: Some("gpt-4.1-mini".to_owned()),
                    thinking_level: Some("low".to_owned()),
                    ..Default::default()
                })
            })
        }),
        get_workspace: Arc::new(move |_| {
            let ws = ws.clone();
            Box::pin(async move { Some(ws) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|_| Box::pin(async { Ok(make_test_runtime()) })),
        read_prior_transcript: None,
        worktree_manager: None,
        launch: Arc::new(move |payload| {
            launched.lock().unwrap().push(payload);
            Box::pin(async { Ok(()) })
        }),
        file_mutator_binary: None,
        shell_binary: None,
        store_is_v2: true,
        write_enabled: None,
        shell_enabled: None,
        worktree_enabled: None,
        structured_output_enabled: Arc::new(|| true),
        acceptance_gates_enabled: Arc::new(|| true),
        resolve_output_schema,
        resolve_acceptance_spec: None,
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: None,
        now: Arc::new(|| 3_000),
        random_uuid: counter_uuid(),
    }
}

/// The retry/resume half: the background runtime's in-memory schema (scoped to the launching
/// chat and workspace) lets an in-process retry relaunch with the original schema, and retry
/// fails closed once the schema is gone (after a restart).
#[tokio::test]
async fn structured_output_retry_relaunches_with_the_remembered_schema_and_fails_closed_after_restart() {
    let root = tempfile::tempdir().unwrap();
    let workspace_dir = root.path().join("workspace");
    std::fs::create_dir_all(&workspace_dir).unwrap();
    let digest = subagent_output_schema_digest(&verdict_schema());
    let completed = completed_structured_run(&digest);
    let scope = BackgroundRunScope { chat_id: "chat-1".to_owned(), workspace_id: "ws-1".to_owned() };

    // The runtime remembered the schema when it launched the run.
    let memory = Arc::new(BackgroundOutputSchemaMemory::new());
    memory.remember("run-bg-so-1", "chat-1", "ws-1", verdict_schema());
    assert_eq!(memory.get("run-bg-so-1", "chat-1", "ws-1"), Some(verdict_schema()));
    assert_eq!(memory.get("run-bg-so-1", "chat-other", "ws-1"), None);
    assert_eq!(memory.get("run-bg-so-1", "chat-1", "ws-other"), None);

    let launched = Arc::new(Mutex::new(Vec::new()));
    let reader = Arc::clone(&memory);
    let in_memory = create_background_retry_resume_adapter(retry_dependencies(
        &workspace_dir,
        Some(Arc::new(move |run_id, scope| reader.get(run_id, &scope.chat_id, &scope.workspace_id))),
        Arc::clone(&launched),
    ));
    in_memory.retry(&scope, &completed).await.expect("in-process retry");
    let payload = launched.lock().unwrap().pop().expect("retry launched");
    assert_eq!(payload.execution.request.as_ref().and_then(|r| r.output_schema.clone()), Some(verdict_schema()));
    assert_eq!(payload.prepared.output_schema_digest.as_deref(), Some(digest.as_str()));

    // Post-restart: nothing resolves the schema, so retry and resume refuse to launch.
    let post_restart_launches = Arc::new(Mutex::new(Vec::new()));
    let post_restart = create_background_retry_resume_adapter(retry_dependencies(
        &workspace_dir,
        Some(Arc::new(|_, _| None)),
        Arc::clone(&post_restart_launches),
    ));
    let retry_error = post_restart.retry(&scope, &completed).await.expect_err("retry fails closed");
    assert!(retry_error.to_lowercase().contains("original outputschema is no longer available"), "{retry_error}");
    let resume_error = post_restart.resume(&scope, &completed, "Continue").await.expect_err("resume fails closed");
    assert!(resume_error.to_lowercase().contains("original outputschema is no longer available"), "{resume_error}");
    assert!(post_restart_launches.lock().unwrap().is_empty());
}

/// The detach half: foreground -> background detach carries the output schema and its digest to
/// the background launch, whose runtime remembers it for the launching chat and workspace only.
#[tokio::test]
async fn detaching_a_structured_output_run_preserves_its_schema_digest_and_scoped_schema() {
    use aiden_subagent_tools::background::detach::{
        DetachableForegroundSubagentRun, SubagentBackgroundBridge, SubagentBackgroundDetachInput,
    };
    use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus};
    use aiden_subagents::wire::SubagentRole;

    let root = tempfile::tempdir().unwrap();
    let workspace_dir = root.path().join("workspace");
    std::fs::create_dir_all(&workspace_dir).unwrap();
    let digest = subagent_output_schema_digest(&verdict_schema());
    let detach_digest = digest.clone();

    let detachable = DetachableForegroundSubagentRun {
        run_id: "run-fg-det".to_owned(),
        group_id: "g-det".to_owned(),
        authority: make_authority("run-fg-det", SubagentExecutionModeV2::Foreground, false),
        task: SubagentTaskRequest {
            previous_run_id: None,
            role: SubagentRole::Reviewer,
            label: "Detached Reviewer".to_owned(),
            task: "Check".to_owned(),
            max_turns: None,
            capabilities: None,
            model: None,
            effort: None,
            worktree: None,
            output_schema: Some(verdict_schema()),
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
        wait_for_result: Arc::new(move |_| {
            let digest = detach_digest.clone();
            Box::pin(async move {
                SubagentTaskResult {
                    role: SubagentRole::Reviewer,
                    label: "Detached Reviewer".to_owned(),
                    status: SubagentTaskStatus::Completed,
                    summary: "Detached structured work.".to_owned(),
                    summary_truncated: None,
                    warning: None,
                    structured_output: Some(json!({ "verdict": "approve", "issues": [] })),
                    structured_output_status: Some("valid".to_owned()),
                    structured_output_source: None,
                    output_schema_digest: Some(digest),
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
        mark_detached: Arc::new(|_| {}),
    };

    // The background runtime's launch: remembers the schema for the launching chat/workspace.
    let memory = Arc::new(BackgroundOutputSchemaMemory::new());
    let launched: Arc<Mutex<Option<BackgroundSubagentLaunchInputV2>>> = Arc::new(Mutex::new(None));
    let (sink, remember) = (Arc::clone(&launched), Arc::clone(&memory));
    let bridge = SubagentBackgroundBridge::new(SubagentBackgroundDetachInput {
        generation_id: "gen-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace: workspace(&workspace_dir),
        owner_document_id: "doc-1".to_owned(),
        get_owner_document_id: None,
        generation_permission: None,
        inherited_ceiling: vec!["read_file".to_owned()],
        lsp_prepass_enabled: None,
        create_watchdog_controller: None,
        detach_foreground_run: Arc::new(move |id| (id == "run-fg-det").then(|| detachable.clone())),
        has_pending_escalation: None,
        current_workspace: None,
        validate_workspace: None,
        chat_exists: None,
        worktree_manager: None,
        worktree_record: None,
        detach_runtime_child: None,
        reattach_runtime_child: None,
        launch: Arc::new(move |payload| {
            if let Some(schema) = payload.execution.request.as_ref().and_then(|r| r.output_schema.clone()) {
                let authority = &payload.prepared.authority;
                remember.remember(
                    &payload.prepared.snapshot.run_id,
                    &authority.chat_id,
                    &authority.workspace_id,
                    schema,
                );
            }
            *sink.lock().unwrap() = Some(payload);
            Box::pin(async { Ok(()) })
        }),
        is_background_enabled: Arc::new(|| true),
        is_worktree_enabled: Arc::new(|| true),
        shell_binary: None,
        store_is_v2: true,
        now: Arc::new(|| 2_000),
        random_uuid: counter_uuid(),
    });

    let detached = bridge.detach_run("run-fg-det").await.expect("detached");
    let payload = launched.lock().unwrap().clone().expect("background launch");
    assert_eq!(payload.prepared.output_schema_digest.as_deref(), Some(digest.as_str()));
    assert_eq!(payload.execution.request.as_ref().and_then(|r| r.output_schema.clone()), Some(verdict_schema()));
    let detached_run_id = detached.snapshot.run_id.clone();
    assert!(memory.get(&detached_run_id, "chat-1", "ws-1").is_some());
    assert_eq!(memory.get(&detached_run_id, "chat-other", "ws-1"), None);
    // The detached snapshot carries no schema text.
    let snapshot_json = serde_json::to_string(&detached.snapshot).unwrap();
    assert!(!snapshot_json.contains("$defs") && !snapshot_json.contains("outputSchema"), "{snapshot_json}");
}
