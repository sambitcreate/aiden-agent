//! port-of: main/services/subagents/forked-context-pruned.test.ts
//!
//! The retry case of `forked-context-pruned.test.ts`: it drives the production
//! `createSubagentRetryPreparationAdapterV2` (this crate's `background::foreground_retry`) with
//! `forkOverflowProfileRoot`, exactly as the desktop installs it
//! (`subagent_background_host.rs` `install_controls`).

use std::sync::Arc;

use aiden_subagent_tools::background::foreground_retry::{
    SubagentRetryChatRecord, SubagentRetryPreparationDependenciesV2, SubagentRetryPreparationRequestV2,
    SubagentRetryStoreV2, create_subagent_retry_preparation_adapter_v2,
};
use aiden_subagent_tools::background::launch::{
    LiveSubagentWorkspace, ResolvedSubagentModel, ResolvedSubagentModelRuntime, ResolvedSubagentProvider,
};
use aiden_subagents::contracts::SubagentTaskResult;
use aiden_subagents::forked_context::read_pruned_fork_overflow_sidecar;
use aiden_subagents::wire::{SubagentRunSnapshotV2, parse_subagent_run_snapshot_v2};
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn dummy_runtime() -> ResolvedSubagentModelRuntime {
    ResolvedSubagentModelRuntime {
        provider: ResolvedSubagentProvider {
            id: "pruned-provider".to_owned(),
            kind: "openai".to_owned(),
            label: "Pruned Provider".to_owned(),
            base_url: "https://test.invalid/v1".to_owned(),
            needs_key: false,
            deployment: Some("hosted".to_owned()),
            is_builtin: false,
        },
        model: ResolvedSubagentModel {
            provider: "pruned-provider".to_owned(),
            id: "pruned-model".to_owned(),
            api: "openai-completions".to_owned(),
            base_url: Some("https://test.invalid/v1".to_owned()),
            context_window: Some(32_768),
            max_tokens: Some(4_096),
        },
    }
}

fn source_snapshot() -> SubagentRunSnapshotV2 {
    parse_subagent_run_snapshot_v2(&json!({
        "version": 2,
        "runId": "run-orig-fork",
        "groupId": "grp-orig",
        "generationId": "gen-orig",
        "chatId": "chat-retry-overflow",
        "workspaceId": "ws-retry",
        "childId": "child-orig",
        "depth": 1,
        "execution": "foreground",
        "context": "fork",
        "authorityRevision": 1,
        "role": "scout",
        "label": "Forked scout",
        "taskPreview": "Investigate",
        "state": "failed",
        "revision": 2,
        "startedAt": 10,
        "updatedAt": 20,
        "finishedAt": 20,
        "providerId": "pruned-provider",
        "modelId": "pruned-model",
        "turns": 1,
        "tools": 0,
        "tokens": 10,
        "warnings": []
    }))
    .expect("source snapshot parses")
}

/// The TS adapter deps: `upsert` succeeds or throws, the child completes and signals it ran.
fn deps(
    profile: &std::path::Path,
    big_chat: SubagentRetryChatRecord,
    fail_upsert: bool,
    child_ran: Arc<tokio::sync::Notify>,
    now: i64,
) -> SubagentRetryPreparationDependenciesV2 {
    let folder = profile.to_string_lossy().into_owned();
    SubagentRetryPreparationDependenciesV2 {
        store: SubagentRetryStoreV2 {
            selection_v2: true,
            reserve_run: Arc::new(|_| Box::pin(async { Ok(()) })),
            release_run_reservation: Arc::new(|_| {}),
            upsert: Arc::new(move |_| {
                Box::pin(
                    async move { if fail_upsert { Err("Simulated retry upsert failure".to_owned()) } else { Ok(()) } },
                )
            }),
            has_acceptance_record: None,
        },
        control_update: Arc::new(|(_, snapshot)| Box::pin(async move { Ok(snapshot) })),
        get_chat: Arc::new(move |_| {
            let chat = big_chat.clone();
            Box::pin(async move { Some(chat) })
        }),
        get_workspace: Arc::new(move |_| {
            let folder = folder.clone();
            Box::pin(async move {
                Some(LiveSubagentWorkspace {
                    id: "ws-retry".to_owned(),
                    name: "Retry Repo".to_owned(),
                    folder_path: Some(folder),
                    permission: "full".to_owned(),
                    managed_worktree: None,
                    created_at: 1,
                    updated_at: 1,
                })
            })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|_| Box::pin(async { Ok(dummy_runtime()) })),
        run_child: Arc::new(move |_| {
            let child_ran = Arc::clone(&child_ran);
            Box::pin(async move {
                child_ran.notify_one();
                Ok(serde_json::from_value::<SubagentTaskResult>(json!({
                    "role": "scout",
                    "label": "Forked scout",
                    "status": "completed",
                    "summary": "done",
                }))
                .expect("result parses"))
            })
        }),
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: None,
        write_enabled: None,
        file_mutator_binary: None,
        has_request_approval: false,
        capture_fork_context: None,
        on_snapshot: None,
        now: Arc::new(move || now),
        random_uuid: Arc::new(uuid_like),
    }
}

fn uuid_like() -> String {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    format!("00000000-0000-4000-8000-{:012}", COUNTER.fetch_add(1, Ordering::SeqCst) + 1)
}

fn request(run_id: &str, child_id: &str, group_id: &str) -> SubagentRetryPreparationRequestV2 {
    SubagentRetryPreparationRequestV2 {
        source: source_snapshot(),
        retry_of_run_id: "run-orig-fork".to_owned(),
        owner_document_id: "doc-1".to_owned(),
        run_id: run_id.to_owned(),
        child_id: child_id.to_owned(),
        group_id: group_id.to_owned(),
    }
}

/// ts: pruned-fork retry writes overflow sidecar for retried runId and cleans up on upsert failure
#[tokio::test]
async fn pruned_fork_retry_writes_overflow_sidecar_for_retried_run_id_and_cleans_up_on_upsert_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();
    let secret = ["sk", "proj", "abcdefghijklmnopqrstuvwxyz123456"].join("-");
    let big_chat = SubagentRetryChatRecord {
        id: "chat-retry-overflow".to_owned(),
        workspace_id: Some("ws-retry".to_owned()),
        provider_id: Some("pruned-provider".to_owned()),
        model: Some("pruned-model".to_owned()),
        updated_at: 500,
        messages: vec![json!({
            "id": "u-big",
            "role": "user",
            "content": format!("Retry big chat {} {secret}", "q".repeat(70_000)),
            "createdAt": 10
        })],
        ..Default::default()
    };

    // Case 1: Successful retry start persists redacted overflow.json under retry runId.
    let child_done = Arc::new(tokio::sync::Notify::new());
    let ok_adapter = create_subagent_retry_preparation_adapter_v2(deps(
        profile,
        big_chat.clone(),
        false,
        Arc::clone(&child_done),
        1_700_000_000_000,
    ))
    .with_pruned_fork_retry(profile.to_path_buf(), true);
    let prepared_ok = ok_adapter.prepare(request("run-retry-ok-1", "child-retry-ok-1", "grp-retry-1")).await.unwrap();
    let ran = child_done.notified();
    (prepared_ok.start)(CancellationToken::new());
    ran.await;
    let settle = prepared_ok.registration.hooks.settle.clone().expect("retry registration settles");
    settle().await.unwrap();

    let sidecar_ok = read_pruned_fork_overflow_sidecar(profile, "run-retry-ok-1").unwrap();
    let sidecar_ok = sidecar_ok.expect("retry must persist pruned-fork overflow sidecar under retry runId");
    assert_eq!(sidecar_ok.chat_id, "chat-retry-overflow");
    assert!(!serde_json::to_string(&sidecar_ok).unwrap().contains("sk-proj-"));

    // Case 2: Failed initial upsert rolls back the written overflow sidecar cleanly.
    let fail_adapter = create_subagent_retry_preparation_adapter_v2(deps(
        profile,
        big_chat,
        true,
        Arc::new(tokio::sync::Notify::new()),
        1_700_000_000_001,
    ))
    .with_pruned_fork_retry(profile.to_path_buf(), true);
    let prepared_fail =
        fail_adapter.prepare(request("run-retry-fail-1", "child-retry-fail-1", "grp-retry-2")).await.unwrap();
    (prepared_fail.start)(CancellationToken::new());
    let settle = prepared_fail.registration.hooks.settle.clone().expect("retry registration settles");
    // `start` hands the initial persistence to the run's task; settle once that write landed
    // (TS `registration.settle()` awaits the persistence tail it already queued).
    let mut settled = settle().await;
    for _ in 0..1_500 {
        if settled.is_err() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        settled = settle().await;
    }
    let err = settled.unwrap_err();
    assert!(err.contains("Simulated retry upsert failure"), "{err}");
    assert!(
        read_pruned_fork_overflow_sidecar(profile, "run-retry-fail-1").unwrap().is_none(),
        "failed retry initial upsert must remove its written overflow sidecar"
    );
}
