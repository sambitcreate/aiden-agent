//! port-of: main/services/subagents/subagent-run-store-dispatcher.test.ts
//! Parity tests for `main/services/subagents/subagent-run-store-dispatcher.test.ts`.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_subagents::run_store_core::SubagentRunStoreError;
use aiden_subagents::run_store_v2::{
    SubagentPrivateRunManifestV2, SubagentRunStoreDispatcher, SubagentRunStoreDispatcherOptions,
    SubagentRunStoreProjection, SubagentRunStoreSelection, SubagentRunStoreV1Backend, SubagentRunStoreV2Backend,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentEffectActivityV1, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshot,
    SubagentRunSnapshotV1, SubagentRunSnapshotV2, SubagentRunState, SubagentRunStateV2,
};

fn v1_snap() -> SubagentRunSnapshotV1 {
    SubagentRunSnapshotV1 {
        version: 1,
        run_id: "run-1".to_owned(),
        group_id: "group-1".to_owned(),
        generation_id: "generation-1".to_owned(),
        child_id: "child-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        revision: 1,
        role: SubagentRole::Reviewer,
        label: "Review".to_owned(),
        task_preview: "Review persistence".to_owned(),
        state: SubagentRunState::Completed,
        started_at: 1,
        updated_at: 2,
        finished_at: Some(2),
        model_id: "test-model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 1,
        tokens: 10,
        activity: None,
        latest_text: None,
        milestones: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        projection_notices: None,
    }
}

fn v2_snap(state: SubagentRunStateV2) -> SubagentRunSnapshotV2 {
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: "run-1".to_owned(),
        group_id: "group-1".to_owned(),
        generation_id: "generation-1".to_owned(),
        child_id: "child-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        revision: 1,
        role: SubagentRole::Reviewer,
        label: "Review".to_owned(),
        task_preview: "Review persistence".to_owned(),
        state,
        started_at: 1,
        updated_at: 2,
        finished_at: if state.is_terminal() { Some(2) } else { None },
        model_id: "test-model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 1,
        tokens: 10,
        activity: (state == SubagentRunStateV2::NeedsAttention).then(|| "Needs attention.".to_owned()),
        latest_text: None,
        milestones: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        projection_notices: None,
        depth: 1,
        parent_run_id: None,
        retry_of_run_id: None,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 0,
        worktree_summary: None,
        usage: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

struct MockV1 {
    log: Arc<Mutex<Vec<String>>>,
}

impl SubagentRunStoreV1Backend for MockV1 {
    fn initialize(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        self.log.lock().unwrap().push("v1.initialize".to_owned());
        Box::pin(async { Ok(()) })
    }
    fn upsert(
        &self,
        snapshot: SubagentRunSnapshotV1,
    ) -> Pin<Box<dyn Future<Output = Result<SubagentRunSnapshotV1, SubagentRunStoreError>> + Send + '_>> {
        self.log.lock().unwrap().push("v1.upsert".to_owned());
        Box::pin(async move { Ok(snapshot) })
    }
    fn get<'a>(
        &'a self,
        _run_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SubagentRunSnapshotV1>, SubagentRunStoreError>> + Send + 'a>> {
        self.log.lock().unwrap().push("v1.get".to_owned());
        Box::pin(async { Ok(Some(v1_snap())) })
    }
    fn get_with_effect_activity<'a>(
        &'a self,
        _run_id: &'a str,
        _chat_id: &'a str,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        Option<(SubagentRunSnapshotV1, Vec<SubagentEffectActivityV1>)>,
                        SubagentRunStoreError,
                    >,
                > + Send
                + 'a,
        >,
    > {
        self.log.lock().unwrap().push("v1.getWithEffectActivity".to_owned());
        Box::pin(async { Ok(Some((v1_snap(), Vec::new()))) })
    }
    fn list_by_chat<'a>(
        &'a self,
        _chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<SubagentRunSnapshotV1>, SubagentRunStoreError>> + Send + 'a>> {
        self.log.lock().unwrap().push("v1.list".to_owned());
        Box::pin(async { Ok(vec![v1_snap()]) })
    }
    fn delete_chat<'a>(
        &'a self,
        _chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        self.log.lock().unwrap().push("v1.delete".to_owned());
        Box::pin(async { Ok(()) })
    }
    fn pending_chat_deletions(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, SubagentRunStoreError>> + Send + '_>> {
        self.log.lock().unwrap().push("v1.pending".to_owned());
        Box::pin(async { Ok(vec!["chat-v1".to_owned()]) })
    }
    fn complete_chat_deletion<'a>(
        &'a self,
        _chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        self.log.lock().unwrap().push("v1.complete".to_owned());
        Box::pin(async { Ok(()) })
    }
    fn flush(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }
    fn close(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }
}

struct MockV2 {
    log: Arc<Mutex<Vec<String>>>,
    snap: SubagentRunSnapshotV2,
    fail_get: Option<String>,
    fail_preflight: Option<String>,
    fail_delete: Option<String>,
}

impl SubagentRunStoreV2Backend for MockV2 {
    fn initialize(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        self.log.lock().unwrap().push("v2.initialize".to_owned());
        Box::pin(async { Ok(()) })
    }
    fn upsert(
        &self,
        snapshot: SubagentRunSnapshotV2,
        _manifest: SubagentPrivateRunManifestV2,
    ) -> Pin<Box<dyn Future<Output = Result<SubagentRunSnapshotV2, SubagentRunStoreError>> + Send + '_>> {
        self.log.lock().unwrap().push("v2.upsert".to_owned());
        Box::pin(async move { Ok(snapshot) })
    }
    fn get<'a>(
        &'a self,
        _run_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SubagentRunSnapshotV2>, SubagentRunStoreError>> + Send + 'a>> {
        self.log.lock().unwrap().push("v2.get".to_owned());
        let err = self.fail_get.clone();
        let snap = self.snap.clone();
        Box::pin(async move {
            if let Some(m) = err {
                return Err(SubagentRunStoreError(m));
            }
            Ok(Some(snap))
        })
    }
    fn get_with_effect_activity<'a>(
        &'a self,
        _run_id: &'a str,
        _chat_id: &'a str,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        Option<(SubagentRunSnapshotV2, Vec<SubagentEffectActivityV1>)>,
                        SubagentRunStoreError,
                    >,
                > + Send
                + 'a,
        >,
    > {
        self.log.lock().unwrap().push("v2.getWithEffectActivity".to_owned());
        let snap = self.snap.clone();
        Box::pin(async move {
            Ok(Some((
                snap,
                vec![SubagentEffectActivityV1 {
                    version: 1,
                    kind: "mcp_mutation".to_owned(),
                    state: "unknown".to_owned(),
                    label: "Tool outcome unknown.".to_owned(),
                    updated_at: 3,
                }],
            )))
        })
    }
    fn list_by_chat<'a>(
        &'a self,
        _chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<SubagentRunSnapshotV2>, SubagentRunStoreError>> + Send + 'a>> {
        self.log.lock().unwrap().push("v2.list".to_owned());
        let snap = self.snap.clone();
        Box::pin(async move { Ok(vec![snap]) })
    }
    fn preflight_chat_deletion<'a>(
        &'a self,
        _chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        self.log.lock().unwrap().push("v2.preflight-delete".to_owned());
        let err = self.fail_preflight.clone();
        Box::pin(async move {
            if let Some(m) = err {
                return Err(SubagentRunStoreError(m));
            }
            Ok(())
        })
    }
    fn delete_chat<'a>(
        &'a self,
        _chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        self.log.lock().unwrap().push("v2.delete".to_owned());
        let err = self.fail_delete.clone();
        Box::pin(async move {
            if let Some(m) = err {
                return Err(SubagentRunStoreError(m));
            }
            Ok(())
        })
    }
    fn pending_chat_deletions(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, SubagentRunStoreError>> + Send + '_>> {
        self.log.lock().unwrap().push("v2.pending".to_owned());
        Box::pin(async { Ok(vec!["chat-v2".to_owned()]) })
    }
    fn complete_chat_deletion<'a>(
        &'a self,
        _chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + 'a>> {
        self.log.lock().unwrap().push("v2.complete".to_owned());
        Box::pin(async { Ok(()) })
    }
    fn flush(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }
    fn close(&self) -> Pin<Box<dyn Future<Output = Result<(), SubagentRunStoreError>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }
}

fn v2_dispatcher_with(
    log: Arc<Mutex<Vec<String>>>,
    projection: SubagentRunStoreProjection,
    mock_v2: MockV2,
) -> SubagentRunStoreDispatcher {
    let l1 = Arc::clone(&log);
    let l2 = Arc::clone(&log);
    SubagentRunStoreDispatcher::new(SubagentRunStoreDispatcherOptions {
        selection: SubagentRunStoreSelection::V2,
        projection,
        v1: Arc::new(MockV1 { log }),
        v2: Arc::new(mock_v2),
        v2_concrete: None,
        prepare_v2: Some(Arc::new(move || {
            l1.lock().unwrap().push("v2.prepare".to_owned());
            Box::pin(async { Ok(()) })
        })),
        checkpoint_v1_mutation: Some(Arc::new(move || {
            l2.lock().unwrap().push("v2.checkpoint".to_owned());
            Box::pin(async { Ok(()) })
        })),
        delete_chat_transcripts: None,
        delete_chat_fork_overflows: None,
    })
}

/// ts: explicit V1 rollback never opens V2 and drops V2-only fields through the exact adapter
#[tokio::test]
async fn explicit_v1_rollback_never_opens_v2_and_drops_v2_only_fields_through_exact_adapter() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let dispatcher = SubagentRunStoreDispatcher::new(SubagentRunStoreDispatcherOptions {
        selection: SubagentRunStoreSelection::V1,
        projection: SubagentRunStoreProjection::Native,
        v1: Arc::new(MockV1 { log: Arc::clone(&log) }),
        v2: Arc::new(MockV2 {
            log: Arc::clone(&log),
            snap: v2_snap(SubagentRunStateV2::Completed),
            fail_get: None,
            fail_preflight: None,
            fail_delete: None,
        }),
        v2_concrete: None,
        prepare_v2: None,
        checkpoint_v1_mutation: None,
        delete_chat_transcripts: None,
        delete_chat_fork_overflows: None,
    });
    dispatcher.initialize().await.unwrap();
    let stopped = v2_snap(SubagentRunStateV2::Stopped);
    let saved = dispatcher
        .upsert(
            SubagentRunSnapshot::V2(Box::new(stopped.clone())),
            Some(SubagentPrivateRunManifestV2::v1_import_for(&stopped)),
        )
        .await
        .unwrap();
    match saved {
        SubagentRunSnapshot::V1(s) => assert_eq!(s.state, SubagentRunState::Interrupted),
        _ => panic!("expected V1 snapshot"),
    }
    assert_eq!(*log.lock().unwrap(), vec!["v1.initialize", "v1.upsert"]);
}

/// ts: V2 selection never falls back to V1 when canonical history fails
#[tokio::test]
async fn v2_selection_never_falls_back_to_v1_when_canonical_history_fails() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let dispatcher = v2_dispatcher_with(
        Arc::clone(&log),
        SubagentRunStoreProjection::Native,
        MockV2 {
            log: Arc::clone(&log),
            snap: v2_snap(SubagentRunStateV2::Completed),
            fail_get: Some("canonical V2 is corrupt".to_owned()),
            fail_preflight: None,
            fail_delete: None,
        },
    );
    dispatcher.initialize().await.unwrap();
    let err = dispatcher.get("run-1").await.unwrap_err();
    assert_eq!(err.0, "canonical V2 is corrupt");
    assert_eq!(*log.lock().unwrap(), vec!["v2.prepare", "v2.initialize", "v2.get"]);
}

/// ts: V2 can expose an exact V1 renderer projection without mutating canonical data
#[tokio::test]
async fn v2_can_expose_exact_v1_renderer_projection_without_mutating_canonical_data() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let attention = v2_snap(SubagentRunStateV2::NeedsAttention);
    let dispatcher = v2_dispatcher_with(
        Arc::clone(&log),
        SubagentRunStoreProjection::V1,
        MockV2 {
            log: Arc::clone(&log),
            snap: attention.clone(),
            fail_get: None,
            fail_preflight: None,
            fail_delete: None,
        },
    );
    dispatcher.initialize().await.unwrap();
    let projected = dispatcher.get("run-1").await.unwrap().unwrap();
    match projected {
        SubagentRunSnapshot::V1(s) => {
            assert_eq!(s.version, 1);
            assert_eq!(s.state, SubagentRunState::Running);
            assert_eq!(s.activity.as_deref(), Some("Needs attention."));
        }
        _ => panic!("expected V1 projection"),
    }
    assert_eq!(attention.version, 2);
    assert_eq!(attention.state, SubagentRunStateV2::NeedsAttention);
}

/// ts: V2 deletion installs V1 first, unions recovery markers, and clears V1 last
#[tokio::test]
async fn v2_deletion_installs_v1_first_unions_recovery_markers_and_clears_v1_last() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let dispatcher = v2_dispatcher_with(
        Arc::clone(&log),
        SubagentRunStoreProjection::Native,
        MockV2 {
            log: Arc::clone(&log),
            snap: v2_snap(SubagentRunStateV2::Completed),
            fail_get: None,
            fail_preflight: None,
            fail_delete: None,
        },
    );
    dispatcher.initialize().await.unwrap();
    dispatcher.delete_chat("chat-1").await.unwrap();
    assert_eq!(dispatcher.pending_chat_deletions().await.unwrap(), vec!["chat-v1".to_owned(), "chat-v2".to_owned()]);
    dispatcher.complete_chat_deletion("chat-1").await.unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        vec![
            "v2.prepare",
            "v2.initialize",
            "v2.preflight-delete",
            "v1.delete",
            "v2.delete",
            "v2.checkpoint",
            "v1.pending",
            "v2.pending",
            "v2.complete",
            "v1.complete",
            "v2.checkpoint",
        ]
    );
}

/// ts: V2 activation refuses to open canonical storage without production migration seams
#[tokio::test]
async fn v2_activation_refuses_to_open_canonical_storage_without_production_migration_seams() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let dispatcher = SubagentRunStoreDispatcher::new(SubagentRunStoreDispatcherOptions {
        selection: SubagentRunStoreSelection::V2,
        projection: SubagentRunStoreProjection::Native,
        v1: Arc::new(MockV1 { log: Arc::clone(&log) }),
        v2: Arc::new(MockV2 {
            log: Arc::clone(&log),
            snap: v2_snap(SubagentRunStateV2::Completed),
            fail_get: None,
            fail_preflight: None,
            fail_delete: None,
        }),
        v2_concrete: None,
        prepare_v2: None,
        checkpoint_v1_mutation: None,
        delete_chat_transcripts: None,
        delete_chat_fork_overflows: None,
    });
    let err = dispatcher.initialize().await.unwrap_err();
    assert!(err.0.contains("requires migration preparation and V1 checkpoint coordination"));
    assert!(log.lock().unwrap().is_empty());
}

/// ts: V2 deletion never advances the V1 checkpoint before its own tombstone
#[tokio::test]
async fn v2_deletion_never_advances_v1_checkpoint_before_its_own_tombstone() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let dispatcher = v2_dispatcher_with(
        Arc::clone(&log),
        SubagentRunStoreProjection::Native,
        MockV2 {
            log: Arc::clone(&log),
            snap: v2_snap(SubagentRunStateV2::Completed),
            fail_get: None,
            fail_preflight: None,
            fail_delete: Some("V2 tombstone failed".to_owned()),
        },
    );
    dispatcher.initialize().await.unwrap();
    let err = dispatcher.delete_chat("chat-1").await.unwrap_err();
    assert_eq!(err.0, "V2 tombstone failed");
    assert_eq!(
        *log.lock().unwrap(),
        vec!["v2.prepare", "v2.initialize", "v2.preflight-delete", "v1.delete", "v2.delete"]
    );
}

/// ts: V2 active-effect preflight leaves both stores untouched
#[tokio::test]
async fn v2_active_effect_preflight_leaves_both_stores_untouched() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let dispatcher = v2_dispatcher_with(
        Arc::clone(&log),
        SubagentRunStoreProjection::Native,
        MockV2 {
            log: Arc::clone(&log),
            snap: v2_snap(SubagentRunStateV2::Completed),
            fail_get: None,
            fail_preflight: Some("active durable effects".to_owned()),
            fail_delete: None,
        },
    );
    dispatcher.initialize().await.unwrap();
    let err = dispatcher.delete_chat("chat-1").await.unwrap_err();
    assert_eq!(err.0, "active durable effects");
    assert_eq!(*log.lock().unwrap(), vec!["v2.prepare", "v2.initialize", "v2.preflight-delete"]);
}

/// ts: dispatcher getWithEffectActivity performs a single store read and honors V1/V2 projection
#[tokio::test]
async fn dispatcher_get_with_effect_activity_performs_single_store_read_and_honors_projection() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let v2_dispatcher = v2_dispatcher_with(
        Arc::clone(&log),
        SubagentRunStoreProjection::V1,
        MockV2 {
            log: Arc::clone(&log),
            snap: v2_snap(SubagentRunStateV2::NeedsAttention),
            fail_get: None,
            fail_preflight: None,
            fail_delete: None,
        },
    );
    v2_dispatcher.initialize().await.unwrap();
    let (snap, effects) = v2_dispatcher.get_with_effect_activity("run-1", "chat-1").await.unwrap().unwrap();
    match snap {
        SubagentRunSnapshot::V1(s) => {
            assert_eq!(s.version, 1);
            assert_eq!(s.state, SubagentRunState::Running);
        }
        _ => panic!("expected V1 projection"),
    }
    assert_eq!(effects.len(), 1);
    assert_eq!(*log.lock().unwrap(), vec!["v2.prepare", "v2.initialize", "v2.getWithEffectActivity"]);

    let v1_log = Arc::new(Mutex::new(Vec::new()));
    let v1_dispatcher = SubagentRunStoreDispatcher::new(SubagentRunStoreDispatcherOptions {
        selection: SubagentRunStoreSelection::V1,
        projection: SubagentRunStoreProjection::Native,
        v1: Arc::new(MockV1 { log: Arc::clone(&v1_log) }),
        v2: Arc::new(MockV2 {
            log: Arc::clone(&v1_log),
            snap: v2_snap(SubagentRunStateV2::Completed),
            fail_get: None,
            fail_preflight: None,
            fail_delete: None,
        }),
        v2_concrete: None,
        prepare_v2: None,
        checkpoint_v1_mutation: None,
        delete_chat_transcripts: None,
        delete_chat_fork_overflows: None,
    });
    v1_dispatcher.initialize().await.unwrap();
    let (v1_s, v1_eff) = v1_dispatcher.get_with_effect_activity("run-1", "chat-1").await.unwrap().unwrap();
    assert!(matches!(v1_s, SubagentRunSnapshot::V1(_)));
    assert!(v1_eff.is_empty());
    assert_eq!(*v1_log.lock().unwrap(), vec!["v1.initialize", "v1.getWithEffectActivity"]);
}
