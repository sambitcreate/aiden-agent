//! Rust-only: a chat that another chat started re-runs its helpers within the limit it was started
//! with. Electron's `background-retry-resume-v2.ts` reads only the workspace's permission there,
//! which lets a re-run do more than the chat itself may (see the defect list of the port).

use std::sync::{Arc, Mutex};

use aiden_subagent_tools::background::launch::{
    BackgroundSubagentLaunchInputV2, LiveSubagentWorkspace, ResolvedSubagentModel, ResolvedSubagentModelRuntime,
    ResolvedSubagentProvider,
};
use aiden_subagent_tools::background::retry_resume::{
    BackgroundRetryChatRecord, BackgroundRetryResumeDependencies, BackgroundRunScope,
    create_background_retry_resume_adapter,
};
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use serde_json::json;

fn runtime() -> ResolvedSubagentModelRuntime {
    ResolvedSubagentModelRuntime {
        provider: ResolvedSubagentProvider {
            id: "openai".to_owned(),
            kind: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            base_url: "https://test.invalid/v1".to_owned(),
            needs_key: false,
            deployment: None,
            is_builtin: false,
        },
        model: ResolvedSubagentModel {
            provider: "openai".to_owned(),
            id: "test-model".to_owned(),
            api: "openai-completions".to_owned(),
            base_url: None,
            context_window: Some(32_768),
            max_tokens: Some(4_096),
        },
    }
}

/// A finished background implementer that could change files.
fn writing_run() -> BackgroundSubagentRunV2 {
    serde_json::from_value(json!({
        "version": 2,
        "manifest": {
            "version": 2, "execution": "background", "context": "fresh", "reusableAuthority": false,
            "acceptedAt": 1_000, "task": "Tidy the notes",
            "authority": {
                "version": 2, "grantId": "grant-1", "treeRootId": "tree-1", "runId": "run-1", "depth": 1,
                "authorityRevision": 1, "generationId": "gen-1", "chatId": "chat-1", "workspaceId": "ws-1",
                "workspaceRevision": "rev-1", "ownerDocumentId": "doc-1", "providerFingerprint": "p-1",
                "modelFingerprint": "m-1", "contextRevision": "ctx-1", "execution": "background",
                "context": "fresh", "thinkingLevel": "off",
                "capabilities": {
                    "workspaceRead": true, "workspaceWrite": true, "shell": false, "web": false,
                    "delegation": false, "mcp": []
                },
                "budgets": {
                    "maxLaunches": 4, "maxDepth": 2, "maxActive": 2, "maxQueued": 4, "maxTurns": 8,
                    "maxToolCalls": 24, "maxOutputChars": 32_000, "maxTokens": 100_000,
                    "maxNetworkOperations": 1, "deadlineMs": 60_000
                },
                "expiresAt": 100_000
            }
        },
        "snapshot": {
            "version": 2, "runId": "run-1", "groupId": "group-1", "generationId": "gen-1", "chatId": "chat-1",
            "workspaceId": "ws-1", "childId": "child-1", "depth": 1, "execution": "background",
            "context": "fresh", "authorityRevision": 1, "role": "implementer", "label": "Tidy",
            "taskPreview": "Tidy the notes", "state": "failed", "revision": 3, "startedAt": 1_000,
            "updatedAt": 2_000, "finishedAt": 2_000, "modelId": "test-model", "turns": 1, "tools": 0,
            "tokens": 100, "warnings": []
        },
        "events": [{ "sequence": 1, "at": 1_000, "kind": "accepted", "state": "queued" }],
        "steering": [], "waitCount": 0, "waitedMs": 0
    }))
    .expect("prior run parses")
}

/// Runs the helper of a chat with `limit` again in a Full workspace; the permission it starts with.
async fn run_again(limit: Option<&str>) -> Result<String, String> {
    let folder = tempfile::tempdir().expect("folder");
    let root = folder.path().to_string_lossy().into_owned();
    let launched: Arc<Mutex<Option<BackgroundSubagentLaunchInputV2>>> = Arc::default();
    let (sink, limit) = (Arc::clone(&launched), limit.map(str::to_owned));
    let adapter = create_background_retry_resume_adapter(BackgroundRetryResumeDependencies {
        get_chat: Arc::new(move |_| {
            let permission_limit = limit.clone();
            Box::pin(async move {
                Some(BackgroundRetryChatRecord {
                    id: "chat-1".to_owned(),
                    workspace_id: Some("ws-1".to_owned()),
                    provider_id: Some("openai".to_owned()),
                    model: Some("test-model".to_owned()),
                    permission_limit,
                    ..Default::default()
                })
            })
        }),
        get_workspace: Arc::new(move |_| {
            let workspace = LiveSubagentWorkspace {
                id: "ws-1".to_owned(),
                name: "Notes".to_owned(),
                folder_path: Some(root.clone()),
                permission: "full".to_owned(),
                managed_worktree: None,
                created_at: 1_000,
                updated_at: 1_000,
            };
            Box::pin(async move { Some(workspace) })
        }),
        launch: Arc::new(move |input| {
            *sink.lock().expect("sink") = Some(input);
            Box::pin(async { Ok(()) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|_| Box::pin(async { Ok(runtime()) })),
        read_prior_transcript: None,
        worktree_manager: None,
        file_mutator_binary: None,
        shell_binary: None,
        store_is_v2: true,
        write_enabled: Some(Arc::new(|| true)),
        shell_enabled: None,
        worktree_enabled: None,
        structured_output_enabled: Arc::new(|| true),
        acceptance_gates_enabled: Arc::new(|| true),
        resolve_output_schema: None,
        resolve_acceptance_spec: None,
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: None,
        now: Arc::new(|| 5_000),
        random_uuid: Arc::new(|| "00000000-0000-4000-8000-000000000001".to_owned()),
    });
    let scope = BackgroundRunScope { chat_id: "chat-1".to_owned(), workspace_id: "ws-1".to_owned() };
    adapter.retry(&scope, &writing_run()).await?;
    let launched = launched.lock().expect("sink").take().expect("launched");
    Ok(launched.execution.permission)
}

#[tokio::test]
async fn a_helper_run_again_never_gets_more_than_its_chat_may_do() {
    assert_eq!(run_again(None).await.as_deref(), Ok("full"));
    assert_eq!(run_again(Some("full")).await.as_deref(), Ok("full"));
    let asked = run_again(Some("ask")).await.expect_err("a writing helper of an Ask chat");
    assert!(asked.contains("requires Full workspace permission"), "{asked}");
    let revoked = run_again(Some("none")).await.expect_err("a chat without workspace access");
    assert!(revoked.contains("revoked"), "{revoked}");
}
