//! port-of: main/services/subagents/subagent-model-verification.test.ts
//!
//! The retry/resume propagation case (#181-3), which drives this crate's production
//! `createBackgroundRetryResumeAdapter` and `createSubagentRetryPreparationAdapterV2`. The other
//! model-verification cases live in
//! `rust/crates/aiden-subagents/tests/parity/subagent_model_verification.rs`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_subagent_tools::background::foreground_retry::{
    SubagentRetryChatRecord, SubagentRetryPreparationDependenciesV2, SubagentRetryPreparationRequestV2,
    SubagentRetryStoreV2, create_subagent_retry_preparation_adapter_v2,
};
use aiden_subagent_tools::background::launch::{
    BackgroundSubagentLaunchInputV2, LiveSubagentWorkspace, ResolvedSubagentModel, ResolvedSubagentModelRuntime,
    ResolvedSubagentProvider,
};
use aiden_subagent_tools::background::retry_resume::{
    BackgroundRetryChatRecord, BackgroundRetryResumeDependencies, BackgroundRunScope,
    create_background_retry_resume_adapter,
};
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentBudgetV2, SubagentCapabilitySetV2, create_subagent_authority_v2,
};
use aiden_subagents::child_runtime::SubagentResponseModelVerificationPolicy;
use aiden_subagents::contracts::SubagentTaskResult;
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRunSnapshotV2, SubagentRunStateV2,
    parse_subagent_run_snapshot_v2,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

/// TS `makeRuntime("anthropic", "claude-sonnet-4")`.
fn make_runtime(provider: &str, model: &str) -> ResolvedSubagentModelRuntime {
    ResolvedSubagentModelRuntime {
        provider: ResolvedSubagentProvider {
            id: provider.to_owned(),
            kind: provider.to_owned(),
            label: "Anthropic".to_owned(),
            base_url: "https://api.anthropic.com".to_owned(),
            needs_key: true,
            deployment: None,
            is_builtin: true,
        },
        model: ResolvedSubagentModel {
            provider: provider.to_owned(),
            id: model.to_owned(),
            api: "anthropic-messages".to_owned(),
            base_url: None,
            context_window: Some(200_000),
            max_tokens: Some(8_192),
        },
    }
}

/// TS `verification = { enabled: true, aliases: { "anthropic/claude-sonnet-4": [...] } }`, bound
/// to the run's runtime as the child runner reads it.
fn verification() -> SubagentResponseModelVerificationPolicy {
    SubagentResponseModelVerificationPolicy {
        expected_provider_id: String::new(),
        expected_model_id: String::new(),
        aliases: Some(HashMap::from([(
            "anthropic/claude-sonnet-4".to_owned(),
            vec!["claude-sonnet-4-20250514".to_owned()],
        )])),
    }
}

fn bound_verification() -> SubagentResponseModelVerificationPolicy {
    SubagentResponseModelVerificationPolicy {
        expected_provider_id: "anthropic".to_owned(),
        expected_model_id: "claude-sonnet-4".to_owned(),
        ..verification()
    }
}

fn workspace(dir: &std::path::Path) -> LiveSubagentWorkspace {
    LiveSubagentWorkspace {
        id: "ws-1".to_owned(),
        name: "Core".to_owned(),
        folder_path: Some(dir.to_string_lossy().into_owned()),
        permission: "ask".to_owned(),
        managed_worktree: None,
        created_at: 1_000,
        updated_at: 1_000,
    }
}

fn prior_snapshot(run_id: &str, execution: &str) -> SubagentRunSnapshotV2 {
    parse_subagent_run_snapshot_v2(&json!({
        "version": 2,
        "runId": run_id,
        "groupId": "group-1",
        "generationId": "gen-1",
        "chatId": "chat-1",
        "workspaceId": "ws-1",
        "childId": "child-1",
        "depth": 1,
        "execution": execution,
        "context": "fresh",
        "authorityRevision": 1,
        "role": "scout",
        "label": "Scout prior",
        "taskPreview": "Inspect auth",
        "state": "failed",
        "revision": 3,
        "startedAt": 1_000,
        "updatedAt": 2_000,
        "finishedAt": 2_000,
        "modelId": "claude-sonnet-4",
        "turns": 1,
        "tools": 0,
        "tokens": 100,
        "warnings": []
    }))
    .expect("prior snapshot parses")
}

/// ts: background retry/resume and foreground retry propagate responseModelVerification, providerId/thinkingLevel, and usage (#181-3)
#[tokio::test]
async fn background_retry_resume_and_foreground_retry_propagate_response_model_verification_provider_thinking_and_usage()
 {
    let dir = tempfile::tempdir().unwrap();
    let ws = workspace(dir.path());

    // 1. Background retry propagates responseModelVerification + snapshot providerId/thinkingLevel.
    let captured_launch: Arc<Mutex<Option<BackgroundSubagentLaunchInputV2>>> = Arc::default();
    let launch_sink = Arc::clone(&captured_launch);
    let bg_ws = ws.clone();
    let bg_adapter = create_background_retry_resume_adapter(BackgroundRetryResumeDependencies {
        get_chat: Arc::new(|_| {
            Box::pin(async {
                Some(BackgroundRetryChatRecord {
                    id: "chat-1".to_owned(),
                    workspace_id: Some("ws-1".to_owned()),
                    provider_id: Some("anthropic".to_owned()),
                    model: Some("claude-sonnet-4".to_owned()),
                    thinking_level: Some("high".to_owned()),
                    ..Default::default()
                })
            })
        }),
        get_workspace: Arc::new(move |_| {
            let ws = bg_ws.clone();
            Box::pin(async move { Some(ws) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|_| Box::pin(async { Ok(make_runtime("anthropic", "claude-sonnet-4")) })),
        read_prior_transcript: None,
        worktree_manager: None,
        launch: Arc::new(move |input| {
            *launch_sink.lock().unwrap() = Some(input);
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
        resolve_output_schema: None,
        resolve_acceptance_spec: None,
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: Some(Arc::new(|()| Box::pin(async { Some(verification()) }))),
        now: Arc::new(|| 5_000),
        random_uuid: Arc::new(|| "00000000-0000-4000-8000-000000000001".to_owned()),
    });
    let prior_authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-prior-1".to_owned(),
        tree_root_id: "tree-prior-1".to_owned(),
        run_id: "run-prior-1".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_revision: "rev-1".to_owned(),
        owner_document_id: "doc-1".to_owned(),
        provider_fingerprint: "p-1".to_owned(),
        model_fingerprint: "m-1".to_owned(),
        context_revision: "ctx-1".to_owned(),
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "high".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            max_launches: 4,
            max_depth: 2,
            max_active: 2,
            max_queued: 4,
            max_turns: 8,
            max_tool_calls: 24,
            max_output_chars: 32_000,
            max_tokens: 100_000,
            max_network_operations: 1,
            deadline_ms: 60_000,
        },
        expires_at: 100_000,
    })
    .unwrap();
    let prior: BackgroundSubagentRunV2 = serde_json::from_value(json!({
        "version": 2,
        "manifest": {
            "version": 2,
            "execution": "background",
            "context": "fresh",
            "reusableAuthority": false,
            "acceptedAt": 1_000,
            "task": "Inspect auth",
            "authority": prior_authority,
        },
        "snapshot": prior_snapshot("run-prior-1", "background"),
        "events": [{ "sequence": 1, "at": 1_000, "kind": "accepted", "state": "queued" }],
        "steering": [],
        "waitCount": 0,
        "waitedMs": 0
    }))
    .unwrap();
    bg_adapter
        .retry(&BackgroundRunScope { chat_id: "chat-1".to_owned(), workspace_id: "ws-1".to_owned() }, &prior)
        .await
        .expect("background retry launches");
    let launched = captured_launch.lock().unwrap().clone().expect("captured launch");
    assert_eq!(launched.execution.response_model_verification, Some(bound_verification()));
    assert_eq!(launched.prepared.snapshot.provider_id.as_deref(), Some("anthropic"));
    assert_eq!(launched.prepared.snapshot.thinking_level.as_deref(), Some("high"));

    // 2. Foreground retry propagates responseModelVerification and persists terminal result.usage.
    let fg_snapshots: Arc<Mutex<Vec<SubagentRunSnapshotV2>>> = Arc::default();
    let captured_fg_verify: Arc<Mutex<Option<Option<SubagentResponseModelVerificationPolicy>>>> = Arc::default();
    let (upsert_sink, verify_sink) = (Arc::clone(&fg_snapshots), Arc::clone(&captured_fg_verify));
    let fg_ws = ws.clone();
    let fg_adapter = create_subagent_retry_preparation_adapter_v2(SubagentRetryPreparationDependenciesV2 {
        store: SubagentRetryStoreV2 {
            selection_v2: true,
            reserve_run: Arc::new(|_| Box::pin(async { Ok(()) })),
            release_run_reservation: Arc::new(|_| {}),
            upsert: Arc::new(move |(snapshot, _manifest)| {
                upsert_sink.lock().unwrap().push(snapshot);
                Box::pin(async { Ok(()) })
            }),
            has_acceptance_record: None,
        },
        control_update: Arc::new(|(_run_id, snapshot)| Box::pin(async move { Ok(snapshot) })),
        get_chat: Arc::new(|_| {
            Box::pin(async {
                Some(SubagentRetryChatRecord {
                    id: "chat-1".to_owned(),
                    workspace_id: Some("ws-1".to_owned()),
                    provider_id: Some("anthropic".to_owned()),
                    model: Some("claude-sonnet-4".to_owned()),
                    thinking_level: Some("medium".to_owned()),
                    ..Default::default()
                })
            })
        }),
        get_workspace: Arc::new(move |_| {
            let ws = fg_ws.clone();
            Box::pin(async move { Some(ws) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|_| Box::pin(async { Ok(make_runtime("anthropic", "claude-sonnet-4")) })),
        run_child: Arc::new(move |child_input| {
            *verify_sink.lock().unwrap() = Some(child_input.response_model_verification.clone());
            Box::pin(async {
                Ok(serde_json::from_value::<SubagentTaskResult>(json!({
                    "role": "scout",
                    "label": "Scout prior",
                    "status": "completed",
                    "summary": "Retry done",
                    "usage": {
                        "inputTokens": 900,
                        "outputTokens": 100,
                        "cacheReadTokens": 300,
                        "cacheWriteTokens": 0,
                        "turns": 1,
                        "estimatedCostUsd": 0.004
                    }
                }))
                .expect("child result parses"))
            })
        }),
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: Some(Arc::new(|()| Box::pin(async { Some(verification()) }))),
        write_enabled: None,
        file_mutator_binary: None,
        has_request_approval: false,
        capture_fork_context: None,
        on_snapshot: None,
        now: Arc::new(|| 5_000),
        random_uuid: Arc::new(|| "00000000-0000-4000-8000-000000000002".to_owned()),
    });
    let fg_source = prior_snapshot("run-fg-prior-1", "foreground");
    let prepared = fg_adapter
        .prepare(SubagentRetryPreparationRequestV2 {
            source: fg_source.clone(),
            retry_of_run_id: fg_source.run_id.clone(),
            owner_document_id: "doc-1".to_owned(),
            run_id: "run-fg-retry-1".to_owned(),
            child_id: "child-fg-retry-1".to_owned(),
            group_id: "group-fg-retry-1".to_owned(),
        })
        .await
        .expect("foreground retry prepares");
    (prepared.start)(CancellationToken::new());
    let mut final_fg = None;
    for _ in 0..1_500 {
        final_fg = fg_snapshots.lock().unwrap().last().cloned();
        if final_fg.as_ref().is_some_and(|s| s.state.is_terminal()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(*captured_fg_verify.lock().unwrap(), Some(Some(bound_verification())));
    let final_fg = final_fg.expect("final foreground snapshot");
    assert_eq!(final_fg.state, SubagentRunStateV2::Completed);
    let usage = final_fg.usage.expect("usage persisted");
    assert_eq!(
        (usage.input_tokens, usage.output_tokens, usage.cache_read_tokens, usage.cache_write_tokens, usage.turns),
        (900, 100, 300, 0, 1)
    );
    assert_eq!(usage.cost_usd, Some(0.004));
}
