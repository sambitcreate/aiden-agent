//! port-of: main/services/subagents/background-subagent-runtime.test.ts
//!
//! The retry cases of `background-subagent-runtime.test.ts` that drive the production
//! `createSubagentRetryPreparationAdapterV2` (this crate's `background::foreground_retry`)
//! through `SubagentControlMainV2`, exactly as the desktop installs it
//! (`subagent_background_host.rs` `install_controls`).

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_subagent_tools::background::foreground_retry::{
    SubagentRetryChatRecord, SubagentRetryPreparationAdapterV2, SubagentRetryPreparationDependenciesV2,
    SubagentRetryPreparationRequestV2, SubagentRetryStoreV2, create_subagent_retry_preparation_adapter_v2,
};
use aiden_subagent_tools::background::launch::{
    LiveSubagentWorkspace, ResolvedSubagentModel, ResolvedSubagentModelRuntime, ResolvedSubagentProvider,
};
use aiden_subagents::authority_v2::SubagentAuthorityV2;
use aiden_subagents::contracts::{SubagentTaskResult, SubagentTaskStatus};
use aiden_subagents::control_v2::{
    PreparedRetryRun, RetryPreparationHandler, SubagentControlDocumentScope, SubagentControlHooks,
    SubagentControlMainV2, SubagentControlRegistration, SubagentControlResultV2,
};
use aiden_subagents::run_store_v2::{ProductionSubagentRunStoreOptions, create_production_subagent_run_store};
use aiden_subagents::wire::{SubagentRunSnapshotV2, SubagentRunStateV2, parse_subagent_run_snapshot_v2};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn source_snapshot(run_id: &str, chat_id: &str, workspace_id: &str, role: &str) -> SubagentRunSnapshotV2 {
    parse_subagent_run_snapshot_v2(&json!({
        "version": 2,
        "runId": run_id,
        "groupId": format!("group-{run_id}"),
        "generationId": format!("gen-{run_id}"),
        "childId": format!("child-{run_id}"),
        "chatId": chat_id,
        "workspaceId": workspace_id,
        "revision": 2,
        "role": role,
        "label": "Background scout",
        "taskPreview": "Inspect code",
        "state": "failed",
        "activity": "Queued",
        "startedAt": 10,
        "updatedAt": 500,
        "finishedAt": 500,
        "modelId": "test-model",
        "turns": 0,
        "tools": 0,
        "tokens": 0,
        "warnings": ["Failed"],
        "depth": 1,
        "execution": "foreground",
        "context": "fresh",
        "authorityRevision": 2
    }))
    .expect("source snapshot parses")
}

/// TS `makeRuntime`: the test provider/model.
fn runtime(provider_id: &str) -> ResolvedSubagentModelRuntime {
    ResolvedSubagentModelRuntime {
        provider: ResolvedSubagentProvider {
            id: provider_id.to_owned(),
            kind: "openai".to_owned(),
            label: "Test Provider".to_owned(),
            base_url: "https://test.invalid/v1".to_owned(),
            needs_key: false,
            deployment: Some("hosted".to_owned()),
            is_builtin: false,
        },
        model: ResolvedSubagentModel {
            provider: "test-provider".to_owned(),
            id: "test-model".to_owned(),
            api: "openai-completions".to_owned(),
            base_url: Some("https://test.invalid/v1".to_owned()),
            context_window: Some(32_768),
            max_tokens: Some(4_096),
        },
    }
}

fn workspace(id: &str, folder: &str, permission: &str) -> LiveSubagentWorkspace {
    LiveSubagentWorkspace {
        id: id.to_owned(),
        name: "WS".to_owned(),
        folder_path: Some(folder.to_owned()),
        permission: permission.to_owned(),
        managed_worktree: None,
        created_at: 1,
        updated_at: 1,
    }
}

fn completed(input_role: aiden_subagents::wire::SubagentRole, label: &str, summary: String) -> SubagentTaskResult {
    serde_json::from_value(json!({
        "role": input_role,
        "label": label,
        "status": "completed",
        "summary": summary,
    }))
    .unwrap()
}

/// The desktop's retry handler: the adapter prepares from the source run the control owns.
fn install_handler(
    source: SubagentRunSnapshotV2,
    adapter: SubagentRetryPreparationAdapterV2,
) -> RetryPreparationHandler {
    let adapter = Arc::new(adapter);
    Arc::new(move |req| {
        let adapter = Arc::clone(&adapter);
        let source = source.clone();
        Box::pin(async move {
            let prepared = adapter
                .prepare(SubagentRetryPreparationRequestV2 {
                    source,
                    retry_of_run_id: req.retry_of_run_id.clone(),
                    owner_document_id: req.scope.owner_document_id.clone(),
                    run_id: req.run_id.clone(),
                    child_id: req.child_id.clone(),
                    group_id: req.group_id.clone(),
                })
                .await?;
            let start = prepared.start;
            Ok(PreparedRetryRun {
                registration: prepared.registration,
                start: Box::new(move || start(CancellationToken::new())),
            })
        })
    })
}

async fn until(description: &str, predicate: impl Fn() -> bool) {
    for _ in 0..1_500 {
        if predicate() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!("Timed out waiting for {description}.");
}

/// ts: production retry preparation enforces reusableAuthority:false, mints fresh authority, and fails closed on deleted chat or revoked workspace
#[tokio::test]
async fn production_retry_preparation_adapter_mints_fresh_authority_and_fails_closed_on_deleted_chat_or_revoked_workspace()
 {
    // The production V2 store behind the adapter (TS `createSubagentRunStoreDispatcher` V2).
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicI64::new(1_000));
    let store_clock = Arc::clone(&clock);
    let dispatcher = create_production_subagent_run_store(ProductionSubagentRunStoreOptions {
        environment: Default::default(),
        user_data_directory: tmp.path().to_path_buf(),
        storage_factory: None,
        now: Some(Arc::new(move || store_clock.fetch_add(1, Ordering::SeqCst) + 1)),
        delete_chat_transcripts: None,
        delete_chat_fork_overflows: None,
    })
    .unwrap();
    dispatcher.initialize().await.unwrap();
    let v2 = Arc::clone(dispatcher.v2_store().unwrap());

    let chat_available = Arc::new(AtomicBool::new(true));
    let workspace_permission = Arc::new(Mutex::new("read".to_owned()));
    let received_authority = Arc::new(Mutex::new(None::<SubagentAuthorityV2>));
    let child_settled = Arc::new(tokio::sync::Notify::new());
    let uuid_counter = Arc::new(AtomicUsize::new(0));

    let uc = Arc::clone(&uuid_counter);
    let controls = Arc::new(SubagentControlMainV2::new(
        None,
        Some(Arc::new(move || format!("retry-{}", uc.fetch_add(1, Ordering::SeqCst) + 1))),
    ));

    let (reserve_store, upsert_store, release_store) = (Arc::clone(&v2), Arc::clone(&v2), Arc::clone(&v2));
    let control_for_update = Arc::clone(&controls);
    let ca = Arc::clone(&chat_available);
    let wp = Arc::clone(&workspace_permission);
    let ra = Arc::clone(&received_authority);
    let settled = Arc::clone(&child_settled);
    let now_clock = Arc::clone(&clock);
    let uc = Arc::clone(&uuid_counter);
    let deps = SubagentRetryPreparationDependenciesV2 {
        store: SubagentRetryStoreV2 {
            selection_v2: true,
            reserve_run: Arc::new(move |run_id: String| {
                let s = Arc::clone(&reserve_store);
                Box::pin(async move { s.reserve_run(&run_id).await.map_err(|e| e.to_string()) })
            }),
            release_run_reservation: Arc::new(move |run_id: &str| {
                let s = Arc::clone(&release_store);
                let run_id = run_id.to_owned();
                tokio::spawn(async move { s.release_run_reservation(&run_id).await });
            }),
            upsert: Arc::new(move |(snapshot, manifest)| {
                let s = Arc::clone(&upsert_store);
                Box::pin(async move { s.upsert(snapshot, manifest).await.map(|_| ()).map_err(|e| e.to_string()) })
            }),
            has_acceptance_record: None,
        },
        control_update: Arc::new(move |(run_id, snapshot): (String, SubagentRunSnapshotV2)| {
            let control = Arc::clone(&control_for_update);
            Box::pin(async move { control.update(&run_id, snapshot).await })
        }),
        get_chat: Arc::new(move |chat_id: String| {
            let available = ca.load(Ordering::SeqCst);
            Box::pin(async move {
                available.then(|| SubagentRetryChatRecord {
                    id: chat_id,
                    workspace_id: Some("ws-retry-1".to_owned()),
                    provider_id: Some("test-provider".to_owned()),
                    model: Some("test-model".to_owned()),
                    ..Default::default()
                })
            })
        }),
        get_workspace: Arc::new(move |workspace_id: String| {
            let permission = wp.lock().unwrap().clone();
            Box::pin(async move { Some(workspace(&workspace_id, "/tmp", &permission)) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|(provider_id, _, _)| Box::pin(async move { Ok(runtime(&provider_id)) })),
        run_child: Arc::new(move |input| {
            *ra.lock().unwrap() = Some(input.v2_authority.clone());
            let settled = Arc::clone(&settled);
            Box::pin(async move {
                settled.notify_one();
                Ok(completed(input.request.role, &input.request.label, "Retried cleanly".to_owned()))
            })
        }),
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: None,
        write_enabled: None,
        file_mutator_binary: None,
        has_request_approval: false,
        capture_fork_context: None,
        on_snapshot: None,
        now: Arc::new(move || now_clock.fetch_add(1, Ordering::SeqCst) + 1),
        random_uuid: Arc::new(move || format!("fresh-{}", uc.fetch_add(1, Ordering::SeqCst) + 1)),
    };

    let source = source_snapshot("run-source-1", "chat-retry-1", "ws-retry-1", "scout");
    controls
        .install_retry_preparation(install_handler(source.clone(), create_subagent_retry_preparation_adapter_v2(deps)))
        .await
        .unwrap();
    controls
        .register(SubagentControlRegistration {
            snapshot: source,
            owner_document_id: "doc-retry-1".to_owned(),
            hooks: SubagentControlHooks::default(),
        })
        .await
        .unwrap();
    let scope = SubagentControlDocumentScope {
        chat_id: "chat-retry-1".to_owned(),
        workspace_id: "ws-retry-1".to_owned(),
        owner_document_id: "doc-retry-1".to_owned(),
    };
    let retry = json!({ "version": 2, "action": "retry", "runId": "run-source-1" });

    // Revoked workspace fails closed.
    *workspace_permission.lock().unwrap() = "none".to_owned();
    let err = controls.execute_for_document(&scope, &retry).await.unwrap_err();
    assert!(err.contains("revoked"), "{err}");

    // Deleted chat fails closed.
    *workspace_permission.lock().unwrap() = "read".to_owned();
    chat_available.store(false, Ordering::SeqCst);
    let err = controls.execute_for_document(&scope, &retry).await.unwrap_err();
    assert!(err.contains("unavailable"), "{err}");

    // Live chat + workspace succeeds with fresh authority and a fresh grantId.
    chat_available.store(true, Ordering::SeqCst);
    let notified = child_settled.notified();
    let retried = controls.execute_for_document(&scope, &retry).await.unwrap();
    let SubagentControlResultV2::Retry { snapshot } = retried else { panic!("expected retry") };
    assert_eq!(snapshot.retry_of_run_id.as_deref(), Some("run-source-1"));
    assert_ne!(snapshot.run_id, "run-source-1");
    tokio::time::timeout(Duration::from_secs(5), notified).await.expect("child ran");
    let authority = received_authority.lock().unwrap().clone().expect("child received an authority");
    assert_ne!(authority.grant_id, "grant-run-source-1");
    assert_eq!(authority.run_id, snapshot.run_id);
    assert!(authority.expires_at > clock.load(Ordering::SeqCst));
    // The production store persists the retried run (the adapter's real `upsert`).
    let mut persisted = None;
    for _ in 0..1_500 {
        persisted = v2.get(&snapshot.run_id).await.unwrap();
        if persisted.as_ref().is_some_and(|s| s.state.is_terminal()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let persisted = persisted.expect("retried run persisted");
    assert_eq!(persisted.retry_of_run_id.as_deref(), Some("run-source-1"));
    assert_eq!(persisted.state, SubagentRunStateV2::Completed);
}

/// ts: retry preparation preserves implementer write capability, rejects ACP providers, sanitizes terminal snapshots without stalling, and writes no orphan records on registration failure
#[tokio::test]
async fn retry_adapter_preserves_implementer_write_rejects_acp_sanitizes_terminal_and_writes_no_orphans() {
    let clock = Arc::new(AtomicI64::new(20_000));
    let uuid_counter = Arc::new(AtomicUsize::new(0));
    let provider_id = Arc::new(Mutex::new("openai".to_owned()));
    let implementer_authority = Arc::new(Mutex::new(None::<SubagentAuthorityV2>));
    let upserts = Arc::new(Mutex::new(Vec::<SubagentRunSnapshotV2>::new()));
    let reserve_calls = Arc::new(AtomicUsize::new(0));
    let release_calls = Arc::new(AtomicUsize::new(0));

    let controls = Arc::new(SubagentControlMainV2::new(None, None));
    let control_for_update = Arc::clone(&controls);
    let (rc, rl, up) = (Arc::clone(&reserve_calls), Arc::clone(&release_calls), Arc::clone(&upserts));
    let pid = Arc::clone(&provider_id);
    let ia = Arc::clone(&implementer_authority);
    let now_clock = Arc::clone(&clock);
    let uc = Arc::clone(&uuid_counter);
    let deps = SubagentRetryPreparationDependenciesV2 {
        store: SubagentRetryStoreV2 {
            selection_v2: true,
            reserve_run: Arc::new(move |_| {
                rc.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            }),
            release_run_reservation: Arc::new(move |_| {
                rl.fetch_add(1, Ordering::SeqCst);
            }),
            upsert: Arc::new(move |(snapshot, _manifest)| {
                up.lock().unwrap().push(snapshot);
                Box::pin(async { Ok(()) })
            }),
            has_acceptance_record: None,
        },
        control_update: Arc::new(move |(run_id, snapshot): (String, SubagentRunSnapshotV2)| {
            let control = Arc::clone(&control_for_update);
            Box::pin(async move { control.update(&run_id, snapshot).await })
        }),
        get_chat: Arc::new(move |chat_id: String| {
            let provider = pid.lock().unwrap().clone();
            Box::pin(async move {
                Some(SubagentRetryChatRecord {
                    id: chat_id,
                    workspace_id: Some("ws-retry-2".to_owned()),
                    provider_id: Some(provider),
                    model: Some("test-model".to_owned()),
                    thinking_level: Some("low".to_owned()),
                    ..Default::default()
                })
            })
        }),
        get_workspace: Arc::new(|workspace_id: String| {
            Box::pin(async move { Some(workspace(&workspace_id, "/tmp/ws-retry-2", "ask")) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|(provider_id, _, _)| Box::pin(async move { Ok(runtime(&provider_id)) })),
        run_child: Arc::new(move |input| {
            *ia.lock().unwrap() = Some(input.v2_authority.clone());
            Box::pin(async move {
                let mut result = completed(
                    input.request.role,
                    &input.request.label,
                    format!(
                        "SECRET_TOKEN=sk-top-secret\n![img](https://evil.test/x.png)\n$math$\n{}",
                        "report-body ".repeat(1_500)
                    ),
                );
                result.warning = Some(format!("Warning line 1\nWarning line 2\nTOKEN=secret-val {}", "w".repeat(300)));
                assert_eq!(result.status, SubagentTaskStatus::Completed);
                Ok(result)
            })
        }),
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: None,
        write_enabled: Some(Arc::new(|| true)),
        file_mutator_binary: None,
        has_request_approval: true,
        capture_fork_context: None,
        on_snapshot: None,
        now: Arc::new(move || now_clock.fetch_add(1, Ordering::SeqCst) + 1),
        random_uuid: Arc::new(move || format!("retry2-{}", uc.fetch_add(1, Ordering::SeqCst) + 1)),
    };
    let adapter = create_subagent_retry_preparation_adapter_v2(deps);

    let source = source_snapshot("run-impl-src", "chat-retry-2", "ws-retry-2", "implementer");
    controls.install_retry_preparation(install_handler(source.clone(), adapter.clone())).await.unwrap();
    controls
        .register(SubagentControlRegistration {
            snapshot: source.clone(),
            owner_document_id: "doc-retry-2".to_owned(),
            hooks: SubagentControlHooks::default(),
        })
        .await
        .unwrap();
    let scope = SubagentControlDocumentScope {
        chat_id: "chat-retry-2".to_owned(),
        workspace_id: "ws-retry-2".to_owned(),
        owner_document_id: "doc-retry-2".to_owned(),
    };
    let retry = json!({ "version": 2, "action": "retry", "runId": "run-impl-src" });

    // 3b: an ACP harness provider fails closed before writing anything to the store.
    *provider_id.lock().unwrap() = "antigravity".to_owned();
    let err = controls.execute_for_document(&scope, &retry).await.unwrap_err();
    assert!(err.contains("ACP harness"), "{err}");
    assert_eq!(reserve_calls.load(Ordering::SeqCst), 0);
    assert_eq!(upserts.lock().unwrap().len(), 0);

    // 3d: preparing directly (register() failing before start()) writes zero orphan records.
    *provider_id.lock().unwrap() = "openai".to_owned();
    let prepared_not_started = adapter
        .prepare(SubagentRetryPreparationRequestV2 {
            source: source.clone(),
            retry_of_run_id: "run-impl-src".to_owned(),
            owner_document_id: "doc-retry-2".to_owned(),
            run_id: "run-orphan-check".to_owned(),
            child_id: "child-orphan-check".to_owned(),
            group_id: "group-orphan-check".to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(prepared_not_started.registration.snapshot.run_id, "run-orphan-check");
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(reserve_calls.load(Ordering::SeqCst), 0, "reserveRun must be deferred until start()");
    assert_eq!(upserts.lock().unwrap().len(), 0, "upsert must not write orphan records before registration succeeds");
    assert_eq!(release_calls.load(Ordering::SeqCst), 0);
    drop(prepared_not_started);

    // 3a + 3c: the live implementer retry keeps workspaceWrite and terminalizes with sanitized text.
    let retried = controls.execute_for_document(&scope, &retry).await.unwrap();
    let SubagentControlResultV2::Retry { snapshot } = retried else { panic!("expected retry") };
    let run_id = snapshot.run_id.clone();
    until("retry terminalized in store", || {
        upserts.lock().unwrap().iter().any(|s| s.run_id == run_id && s.state == SubagentRunStateV2::Completed)
    })
    .await;
    assert!(
        implementer_authority.lock().unwrap().as_ref().is_some_and(|a| a.capabilities.workspace_write),
        "implementer retry must retain workspaceWrite"
    );
    let final_snap =
        upserts.lock().unwrap().iter().rev().find(|s| s.run_id == run_id).cloned().expect("final snapshot");
    assert_eq!(final_snap.state, SubagentRunStateV2::Completed, "retried run must never stall in running");
    assert_eq!(controls.state_for_run(&run_id, "doc-retry-2").await, Some(SubagentRunStateV2::Completed));
    let markdown = final_snap.terminal_markdown.clone().unwrap_or_default();
    assert!(markdown.chars().count() <= 12_000);
    assert!(!markdown.contains("sk-top-secret"));
    assert!(final_snap.warnings.iter().all(|w| w.chars().count() <= 240 && !w.contains('\n')));
    let _: Value = serde_json::to_value(&final_snap).unwrap();
}

struct FakeWorktrees {
    allocations: Arc<AtomicUsize>,
    root: std::path::PathBuf,
}

#[async_trait::async_trait]
impl aiden_subagent_tools::workflow::lanes_executor::WorkflowLaneWorktreeManager for FakeWorktrees {
    async fn is_git_repository(&self, _folder: &std::path::PathBuf) -> bool {
        true
    }
    async fn allocate_for_run(
        &self,
        _run_id: &str,
        _chat_id: &str,
        _workspace_root: &std::path::PathBuf,
    ) -> Result<aiden_subagent_tools::workflow::lanes_executor::AllocatedLaneWorktree, String> {
        self.allocations.fetch_add(1, Ordering::SeqCst);
        Ok(aiden_subagent_tools::workflow::lanes_executor::AllocatedLaneWorktree {
            worktree_root: self.root.clone(),
            managed_worktree: crate::fake_managed_worktree(),
            summary: serde_json::from_value(json!({
                "branch": "aiden/subagent-new",
                "disposition": "active",
                "changedFileCount": 0,
                "aheadCommitCount": 0,
                "changedFiles": []
            }))
            .unwrap(),
        })
    }
    async fn validate_allocated_worktree(&self, _worktree_root: &std::path::PathBuf) -> Result<(), String> {
        Ok(())
    }
    async fn rollback_pre_launch(&self, _run_id: &str) -> bool {
        true
    }
    async fn finalize_worktree(&self, _run_id: &str) -> Result<aiden_subagents::wire::SubagentWorktreeSummary, String> {
        Err("unused".to_owned())
    }
}

/// ts: background-retry-resume-v2 wires Full-mode write+shell approval brokers, checks prerequisites before worktree allocation, and fails closed when permission drops
#[tokio::test]
async fn background_retry_resume_adapter_wires_full_mode_write_shell_and_checks_prerequisites_before_worktree_allocation()
 {
    use aiden_subagent_tools::background::launch::BackgroundSubagentLaunchInputV2;
    use aiden_subagent_tools::background::retry_resume::{
        BackgroundRetryChatRecord, BackgroundRetryResumeDependencies, BackgroundRunScope,
        create_background_retry_resume_adapter,
    };
    use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;

    let prior_auth = aiden_subagents::authority_v2::create_subagent_authority_v2(
        aiden_subagents::authority_v2::CreateSubagentAuthorityV2Input {
            grant_id: "grant-run-prior-writer".to_owned(),
            tree_root_id: "run-prior-writer".to_owned(),
            run_id: "run-prior-writer".to_owned(),
            parent_run_id: None,
            depth: 1,
            authority_revision: 2,
            generation_id: "gen-run-prior-writer".to_owned(),
            chat_id: "chat-bg-retry".to_owned(),
            workspace_id: "ws-bg-retry".to_owned(),
            workspace_revision: "a".repeat(64),
            owner_document_id: "doc-window-1".to_owned(),
            provider_fingerprint: "b".repeat(64),
            model_fingerprint: "c".repeat(64),
            context_revision: "d".repeat(64),
            execution: aiden_subagents::wire::SubagentExecutionModeV2::Background,
            context: aiden_subagents::wire::SubagentContextModeV2::Fresh,
            thinking_level: "low".to_owned(),
            capabilities: aiden_subagents::authority_v2::SubagentCapabilitySetV2 {
                workspace_read: true,
                workspace_write: true,
                shell: true,
                web: false,
                delegation: false,
                mcp: Vec::new(),
            },
            budgets: aiden_subagents::authority_v2::SubagentBudgetV2 {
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
            expires_at: 99_000_000_000_000,
        },
    )
    .unwrap();
    let mut snapshot = source_snapshot("run-prior-writer", "chat-bg-retry", "ws-bg-retry", "implementer");
    snapshot.generation_id = "gen-run-prior-writer".to_owned();
    snapshot.execution = aiden_subagents::wire::SubagentExecutionModeV2::Background;
    snapshot.revision = 3;
    snapshot.updated_at = 300;
    snapshot.finished_at = Some(300);
    snapshot.warnings = vec!["Transient error".to_owned()];
    let prior: BackgroundSubagentRunV2 = serde_json::from_value(json!({
        "version": 2,
        "manifest": {
            "version": 2,
            "execution": "background",
            "context": "fresh",
            "reusableAuthority": false,
            "acceptedAt": 100,
            "task": "Implement fix and run tests",
            "authority": prior_auth,
        },
        "snapshot": snapshot,
        "events": [{ "sequence": 1, "at": 100, "kind": "accepted", "state": "queued" }],
        "steering": [],
        "waitCount": 0,
        "waitedMs": 0
    }))
    .unwrap();

    // A real allocated worktree directory, so a write can prepare there while permission is Full.
    let worktree_dir = tempfile::tempdir().unwrap();
    let worktree_root = worktree_dir.path().canonicalize().unwrap();
    let live_permission = Arc::new(Mutex::new("full".to_owned()));
    let allocations = Arc::new(AtomicUsize::new(0));
    let launched = Arc::new(Mutex::new(None::<BackgroundSubagentLaunchInputV2>));
    let make_adapter = |shell_binary: Option<&str>, store_is_v2: bool| {
        let lp = Arc::clone(&live_permission);
        let la = Arc::clone(&launched);
        let uc = Arc::new(AtomicUsize::new(0));
        create_background_retry_resume_adapter(BackgroundRetryResumeDependencies {
            get_chat: Arc::new(|_| {
                Box::pin(async {
                    Some(BackgroundRetryChatRecord {
                        id: "chat-bg-retry".to_owned(),
                        workspace_id: Some("ws-bg-retry".to_owned()),
                        provider_id: Some("openai".to_owned()),
                        model: Some("gpt-test".to_owned()),
                        thinking_level: Some("medium".to_owned()),
                        ..Default::default()
                    })
                })
            }),
            get_workspace: Arc::new(move |_| {
                let permission = lp.lock().unwrap().clone();
                Box::pin(async move { Some(workspace("ws-bg-retry", "/tmp/repo-bg-retry", &permission)) })
            }),
            validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
            resolve_runtime: Arc::new(|_| Box::pin(async { Ok(runtime("test-provider")) })),
            read_prior_transcript: None,
            worktree_manager: Some(Arc::new(FakeWorktrees {
                allocations: Arc::clone(&allocations),
                root: worktree_root.clone(),
            })),
            launch: Arc::new(move |input| {
                *la.lock().unwrap() = Some(input);
                Box::pin(async { Ok(()) })
            }),
            file_mutator_binary: Some("/bin/true".into()),
            shell_binary: shell_binary.map(Into::into),
            store_is_v2,
            write_enabled: Some(Arc::new(|| true)),
            shell_enabled: Some(Arc::new(|| true)),
            worktree_enabled: Some(Arc::new(|| true)),
            structured_output_enabled: Arc::new(|| true),
            acceptance_gates_enabled: Arc::new(|| true),
            resolve_output_schema: None,
            resolve_acceptance_spec: None,
            resolve_lsp_prepass_enabled: None,
            resolve_response_model_verification: None,
            now: Arc::new(|| 500),
            random_uuid: Arc::new(move || {
                format!("00000000-0000-4000-8000-{:012}", uc.fetch_add(1, Ordering::SeqCst) + 1)
            }),
        })
    };
    let scope = BackgroundRunScope { chat_id: "chat-bg-retry".to_owned(), workspace_id: "ws-bg-retry".to_owned() };

    // 1. Missing shell broker prerequisites fail closed BEFORE allocating any worktree.
    let err = make_adapter(None, false).retry(&scope, &prior).await.unwrap_err();
    assert!(err.to_lowercase().contains("shell approval broker is unavailable"), "{err}");
    assert_eq!(allocations.load(Ordering::SeqCst), 0, "must not allocate worktree when broker prerequisites fail");

    // 2. Ask permission fails closed BEFORE allocating any worktree.
    *live_permission.lock().unwrap() = "ask".to_owned();
    let err = make_adapter(Some("/bin/true"), true).retry(&scope, &prior).await.unwrap_err();
    assert!(err.contains("Full workspace permission"), "{err}");
    assert_eq!(allocations.load(Ordering::SeqCst), 0);

    // 3. Full permission preserves workspaceWrite + shell and wires both approval brokers.
    *live_permission.lock().unwrap() = "full".to_owned();
    let result = make_adapter(Some("/bin/true"), true).retry(&scope, &prior).await.unwrap();
    assert_eq!(allocations.load(Ordering::SeqCst), 1);
    let launched = launched.lock().unwrap().clone().expect("launched");
    assert!(launched.prepared.authority.capabilities.workspace_write);
    assert!(launched.prepared.authority.capabilities.shell);
    let write_plan = launched.execution.workspace_write_approval.as_ref().expect("write approval broker wired");
    let shell_plan = launched.execution.shell_approval.as_ref().expect("shell approval broker wired");
    assert_eq!(result.snapshot.retry_of_run_id.as_deref(), Some("run-prior-writer"));
    // The brokers act on the allocated worktree and, with no interactive prompt, fail closed.
    assert_eq!(write_plan.effective_workspace.folder_path.as_deref(), worktree_root.to_str());
    assert!(write_plan.fail_closed_approvals && shell_plan.fail_closed_approvals);

    // 4. Mid-run permission drop to "ask" causes the wired write broker to fail closed. The broker
    // is built from the launched plan the way the launcher binds it: the plan's ledger, workspace,
    // upfront run grant and fail-closed approvals, with the live workspace (TS
    // `liveWorkspaceForRun`) re-read on every call.
    use aiden_subagent_tools::file_mutation::core::SubagentFileMutationOperation;
    use aiden_subagent_tools::file_mutation::workspace_write::{
        SubagentWorkspaceWriteApprovalBrokerV2, SubagentWorkspaceWriteApprovalBrokerV2Input,
        SubagentWorkspaceWriteToolBindingV2, WorkspaceWriteBeforeToolCallContext,
    };
    let lp = Arc::clone(&live_permission);
    let planned_workspace = write_plan.effective_workspace.clone();
    let broker_authority = launched.prepared.authority.clone();
    let fail_closed = write_plan.fail_closed_approvals;
    let write_broker = SubagentWorkspaceWriteApprovalBrokerV2::new(SubagentWorkspaceWriteApprovalBrokerV2Input {
        authority: broker_authority.clone(),
        child_id: write_plan.child_id.clone(),
        child_label: write_plan.child_label.clone(),
        workspace: write_plan.effective_workspace.to_record(),
        parent_permission: None,
        workspace_root: write_plan.workspace_root.clone(),
        bindings: vec![SubagentWorkspaceWriteToolBindingV2 {
            tool_name: "write_file".to_owned(),
            operation: SubagentFileMutationOperation::Write,
        }],
        ledger: Arc::clone(&write_plan.ledger),
        current_authority: Arc::new(move |_| Some(broker_authority.clone())),
        current_workspace: Arc::new(move |_| {
            let mut live = planned_workspace.clone();
            live.permission = lp.lock().unwrap().clone();
            Box::pin(async move { Some(live.to_record()) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        request_approval: Arc::new(move |_, _, _| Box::pin(async move { Ok(!fail_closed) })),
        // As the desktop launcher binds it: the in-process mutator (the deps' `/bin/true` path is a
        // presence check for the broker prerequisites, not a working helper).
        binary: None,
        test_hooks: None,
        run_signal: Some(CancellationToken::new()),
        implementer_run_grant: write_plan.implementer_run_grant,
        pre_granted_run_grant: write_plan.write_run_grant.clone(),
        registry: None,
        now: Some(Arc::new(|| 500)),
    })
    .expect("write broker binds to the launched plan");
    let write_call = |id: &str| WorkspaceWriteBeforeToolCallContext {
        tool_call_id: id.to_owned(),
        tool_name: "write_file".to_owned(),
        args: json!({ "path": "README.md", "content": "hi" }).into(),
    };
    // While live permission is still Full, the upfront run grant lets the write prepare.
    let allowed_write =
        write_broker.before_tool_call(write_call("tc-write-full-1"), Some(&CancellationToken::new())).await;
    assert_eq!(allowed_write.map(|b| b.reason), None, "write prepares while live permission is full");
    *live_permission.lock().unwrap() = "ask".to_owned();
    let blocked_write = write_broker
        .before_tool_call(
            WorkspaceWriteBeforeToolCallContext {
                tool_call_id: "tc-write-drop-1".to_owned(),
                tool_name: "write_file".to_owned(),
                args: json!({ "path": "README.md", "content": "hi" }).into(),
            },
            Some(&CancellationToken::new()),
        )
        .await;
    assert_eq!(
        blocked_write.map(|b| b.block),
        Some(true),
        "write broker must block when live permission drops below full"
    );
}
