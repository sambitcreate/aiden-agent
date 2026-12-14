//! port-of: main/services/subagents/subagent-run-store-v2-migration.test.ts
//! Parity tests for `main/services/subagents/subagent-run-store-v2-migration.test.ts`.

use std::sync::{Arc, Mutex};

use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentBudgetV2, SubagentCapabilitySetV2, create_subagent_authority_v2,
};
use aiden_subagents::run_store_io::{
    BoxStorageFuture, SubagentRunStoreReadResult, SubagentRunStoreStorage, SubagentRunStoreStorageError,
};
use aiden_subagents::run_store_v2::{
    MigrationStatusV2, SubagentPrivateRunManifestV2, migrate_subagent_run_store_v2, parse_subagent_run_database_v2,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV1, SubagentRunSnapshotV2,
    SubagentRunState, SubagentRunStateV2,
};

struct MemState {
    contents: Option<Vec<u8>>,
    generation: String,
    writes: usize,
    mutate_after_write: Option<Box<dyn FnOnce() + Send>>,
    lose_write_number: Option<usize>,
}

struct MemStore {
    state: Arc<Mutex<MemState>>,
}

impl SubagentRunStoreStorage for MemStore {
    fn cleanup(&self) -> BoxStorageFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    fn read(&self) -> BoxStorageFuture<'_, SubagentRunStoreReadResult> {
        Box::pin(async {
            let st = self.state.lock().unwrap();
            match &st.contents {
                None => Ok(SubagentRunStoreReadResult::Missing),
                Some(b) => {
                    Ok(SubagentRunStoreReadResult::Data { contents: b.clone(), generation: st.generation.clone() })
                }
            }
        })
    }
    fn write<'a>(&'a self, expected: &'a str, contents: &'a str) -> BoxStorageFuture<'a, String> {
        Box::pin(async move {
            let (generation, cb, lose) = {
                let mut st = self.state.lock().unwrap();
                if expected != st.generation {
                    return Err(SubagentRunStoreStorageError::io("destination changed"));
                }
                st.writes += 1;
                st.contents = Some(contents.as_bytes().to_vec());
                st.generation = format!("{:x}-1-1-1-1-1-1-1-1", st.writes);
                let cb = st.mutate_after_write.take();
                let lose = st.lose_write_number == Some(st.writes);
                (st.generation.clone(), cb, lose)
            };
            if let Some(f) = cb {
                f();
            }
            if lose {
                return Err(SubagentRunStoreStorageError::io("response lost"));
            }
            Ok(generation)
        })
    }
    fn sync_directory(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn close(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn v1_snap(state: SubagentRunState) -> SubagentRunSnapshotV1 {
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
        task_preview: "Review migration.".to_owned(),
        state,
        started_at: 1_000,
        updated_at: 2_000,
        finished_at: if state.is_terminal() { Some(2_000) } else { None },
        model_id: "test-model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 1,
        tokens: 10,
        activity: if state.is_terminal() { None } else { Some("Reading files".to_owned()) },
        latest_text: None,
        milestones: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        projection_notices: None,
    }
}

fn v1_state(runs: Vec<SubagentRunSnapshotV1>) -> Arc<Mutex<MemState>> {
    let payload = format!(
        "{}\n",
        serde_json::to_string_pretty(&serde_json::json!({
            "version": 1,
            "runs": runs,
            "pendingChatDeletions": []
        }))
        .unwrap()
    );
    Arc::new(Mutex::new(MemState {
        contents: Some(payload.into_bytes()),
        generation: "a-1-1-1-1-1-1-1-1".to_owned(),
        writes: 0,
        mutate_after_write: None,
        lose_write_number: None,
    }))
}

fn empty_state() -> Arc<Mutex<MemState>> {
    Arc::new(Mutex::new(MemState {
        contents: None,
        generation: "missing".to_owned(),
        writes: 0,
        mutate_after_write: None,
        lose_write_number: None,
    }))
}

/// ts: parallel V2 migration commits without changing V1 bytes
#[tokio::test]
async fn parallel_v2_migration_commits_without_changing_v1_bytes() {
    let mut r2 = v1_snap(SubagentRunState::Running);
    r2.run_id = "run-2".to_owned();
    r2.child_id = "child-2".to_owned();
    let v1 = v1_state(vec![v1_snap(SubagentRunState::Completed), r2]);
    let original = v1.lock().unwrap().contents.clone();
    let v2 = empty_state();

    let migrated = migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&v1) },
        &MemStore { state: Arc::clone(&v2) },
        || 3_000,
    )
    .await
    .unwrap();

    assert_eq!(migrated.migration.status, MigrationStatusV2::Committed);
    let r1_m = migrated.snapshots.iter().find(|s| s.run_id == "run-1").unwrap();
    let r2_m = migrated.snapshots.iter().find(|s| s.run_id == "run-2").unwrap();
    assert_eq!(r1_m.state, SubagentRunStateV2::Completed);
    assert_eq!(r2_m.state, SubagentRunStateV2::Interrupted);
    assert!(migrated.manifests.iter().all(|m| !m.reusable_authority));
    assert_eq!(v1.lock().unwrap().contents, original);
    assert_eq!(v1.lock().unwrap().writes, 0);
    assert_eq!(v2.lock().unwrap().writes, 2);
}

/// ts: prepared migration resumes and committed migration is idempotent
#[tokio::test]
async fn prepared_migration_resumes_and_committed_migration_is_idempotent() {
    let v1 = v1_state(vec![v1_snap(SubagentRunState::Completed)]);
    let v2 = empty_state();
    let first = migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&v1) },
        &MemStore { state: Arc::clone(&v2) },
        || 3_000,
    )
    .await
    .unwrap();
    let writes = v2.lock().unwrap().writes;
    let second = migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&v1) },
        &MemStore { state: Arc::clone(&v2) },
        || 4_000,
    )
    .await
    .unwrap();
    assert_eq!(second, first);
    assert_eq!(v2.lock().unwrap().writes, writes);
}

/// ts: a write that lands but reports failure resumes to the same committed store
#[tokio::test]
async fn write_that_lands_but_reports_failure_resumes_to_same_committed_store() {
    let clean_v1 = v1_state(vec![v1_snap(SubagentRunState::Completed)]);
    let clean_v2 = empty_state();
    migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&clean_v1) },
        &MemStore { state: Arc::clone(&clean_v2) },
        || 3_000,
    )
    .await
    .unwrap();
    let clean_bytes = clean_v2.lock().unwrap().contents.clone();

    for lost in [1usize, 2usize] {
        let v1_l = v1_state(vec![v1_snap(SubagentRunState::Completed)]);
        let source_bytes = v1_l.lock().unwrap().contents.clone();
        let v2_l = empty_state();
        v2_l.lock().unwrap().lose_write_number = Some(lost);
        let err = migrate_subagent_run_store_v2(
            &MemStore { state: Arc::clone(&v1_l) },
            &MemStore { state: Arc::clone(&v2_l) },
            || 3_000,
        )
        .await
        .unwrap_err();
        assert!(err.0.contains("response lost"));
        v2_l.lock().unwrap().lose_write_number = None;
        migrate_subagent_run_store_v2(
            &MemStore { state: Arc::clone(&v1_l) },
            &MemStore { state: Arc::clone(&v2_l) },
            || 4_000,
        )
        .await
        .unwrap();
        assert_eq!(v2_l.lock().unwrap().contents, clean_bytes);
        assert_eq!(v1_l.lock().unwrap().contents, source_bytes);
    }
}

/// ts: committed migration survives filesystem generation changes when V1 bytes are identical
#[tokio::test]
async fn committed_migration_survives_filesystem_generation_changes_when_v1_bytes_identical() {
    let v1 = v1_state(vec![v1_snap(SubagentRunState::Completed)]);
    let v2 = empty_state();
    let first = migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&v1) },
        &MemStore { state: Arc::clone(&v2) },
        || 3_000,
    )
    .await
    .unwrap();
    let writes = v2.lock().unwrap().writes;

    v1.lock().unwrap().generation = "b-1-1-1-1-1-1-1-1".to_owned();

    let second = migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&v1) },
        &MemStore { state: Arc::clone(&v2) },
        || 4_000,
    )
    .await
    .unwrap();
    assert_eq!(second, first);
    assert_eq!(v2.lock().unwrap().writes, writes);
}

/// ts: prepared migration commits across filesystem generation changes when V1 bytes are identical
#[tokio::test]
async fn prepared_migration_commits_across_filesystem_generation_changes_when_v1_bytes_identical() {
    let v1 = v1_state(vec![v1_snap(SubagentRunState::Completed)]);
    let v2 = empty_state();
    let v1_c = Arc::clone(&v1);
    v2.lock().unwrap().mutate_after_write = Some(Box::new(move || {
        v1_c.lock().unwrap().generation = "b-1-1-1-1-1-1-1-1".to_owned();
    }));

    let migrated = migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&v1) },
        &MemStore { state: Arc::clone(&v2) },
        || 3_000,
    )
    .await
    .unwrap();
    assert_eq!(migrated.migration.status, MigrationStatusV2::Committed);
    assert_eq!(v2.lock().unwrap().writes, 2);
}

/// ts: source drift after prepare preserves both stores and blocks commit
#[tokio::test]
async fn source_drift_after_prepare_preserves_both_stores_and_blocks_commit() {
    let v1_d = v1_state(vec![v1_snap(SubagentRunState::Completed)]);
    let v2_d = empty_state();
    let v1_dc = Arc::clone(&v1_d);
    v2_d.lock().unwrap().mutate_after_write = Some(Box::new(move || {
        let mut guard = v1_dc.lock().unwrap();
        guard.contents.as_mut().unwrap().push(b' ');
        guard.generation = "b-1-1-1-1-1-1-1-1".to_owned();
    }));
    let err = migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&v1_d) },
        &MemStore { state: Arc::clone(&v2_d) },
        || 3_000,
    )
    .await
    .unwrap_err();
    assert!(err.0.contains("changed before"));
    assert_eq!(v2_d.lock().unwrap().writes, 1);
    let raw_v2 = String::from_utf8(v2_d.lock().unwrap().contents.clone().unwrap()).unwrap();
    assert!(raw_v2.contains(r#""status": "prepared""#));
}

/// ts: invalid V1 and corrupt V2 evidence fail closed without fallback or rewrite
#[tokio::test]
async fn invalid_v1_and_corrupt_v2_evidence_fail_closed_without_fallback_or_rewrite() {
    let bad_v1 = Arc::new(Mutex::new(MemState {
        contents: Some(br#"{"version":1,"version":1,"runs":[]}"#.to_vec()),
        generation: "a-1-1-1-1-1-1-1-1".to_owned(),
        writes: 0,
        mutate_after_write: None,
        lose_write_number: None,
    }));
    let empty_v2 = empty_state();
    assert!(
        migrate_subagent_run_store_v2(
            &MemStore { state: Arc::clone(&bad_v1) },
            &MemStore { state: Arc::clone(&empty_v2) },
            || 3_000,
        )
        .await
        .is_err()
    );
    assert_eq!(bad_v1.lock().unwrap().writes, 0);
    assert_eq!(empty_v2.lock().unwrap().writes, 0);

    let empty_file_v1 = Arc::new(Mutex::new(MemState {
        contents: Some(Vec::new()),
        generation: "d-1-1-1-1-1-1-1-1".to_owned(),
        writes: 0,
        mutate_after_write: None,
        lose_write_number: None,
    }));
    let missing_v2 = empty_state();
    assert!(
        migrate_subagent_run_store_v2(
            &MemStore { state: Arc::clone(&empty_file_v1) },
            &MemStore { state: Arc::clone(&missing_v2) },
            || 3_000,
        )
        .await
        .is_err()
    );
    assert_eq!(empty_file_v1.lock().unwrap().writes, 0);
    assert_eq!(missing_v2.lock().unwrap().writes, 0);

    let corrupt_v2 = Arc::new(Mutex::new(MemState {
        contents: Some(b"not json".to_vec()),
        generation: "c-1-1-1-1-1-1-1-1".to_owned(),
        writes: 0,
        mutate_after_write: None,
        lose_write_number: None,
    }));
    let err = migrate_subagent_run_store_v2(
        &MemStore { state: v1_state(vec![v1_snap(SubagentRunState::Completed)]) },
        &MemStore { state: Arc::clone(&corrupt_v2) },
        || 3_000,
    )
    .await
    .unwrap_err();
    assert!(err.0.contains("V2 migration evidence"));
    assert_eq!(corrupt_v2.lock().unwrap().writes, 0);
}

/// ts: committed migration verification accepts later exact native V2 manifests
#[tokio::test]
async fn committed_migration_verification_accepts_later_exact_native_v2_manifests() {
    let v1_m = empty_state();
    let v2_m = empty_state();
    let mut migrated = migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&v1_m) },
        &MemStore { state: Arc::clone(&v2_m) },
        || 3_000,
    )
    .await
    .unwrap();
    let run = SubagentRunSnapshotV2 {
        version: 2,
        run_id: "run-native".to_owned(),
        group_id: "group-native".to_owned(),
        generation_id: "generation-native".to_owned(),
        child_id: "child-native".to_owned(),
        chat_id: "chat-native".to_owned(),
        workspace_id: "workspace-native".to_owned(),
        revision: 1,
        role: SubagentRole::Reviewer,
        label: "Review".to_owned(),
        task_preview: "Review native persistence.".to_owned(),
        state: SubagentRunStateV2::Completed,
        started_at: 3_000,
        updated_at: 4_000,
        finished_at: Some(4_000),
        model_id: "test-model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 0,
        tokens: 10,
        activity: None,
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
        authority_revision: 1,
        worktree_summary: None,
        usage: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        workflow: None,
        can_resume_workflow: None,
    };
    let authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-native".to_owned(),
        tree_root_id: "tree-native".to_owned(),
        run_id: run.run_id.clone(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: run.generation_id.clone(),
        chat_id: run.chat_id.clone(),
        workspace_id: run.workspace_id.clone(),
        workspace_revision: "workspace-revision-native".to_owned(),
        owner_document_id: "1:1:document".to_owned(),
        provider_fingerprint: "provider-fingerprint".to_owned(),
        model_fingerprint: "model-fingerprint".to_owned(),
        context_revision: "context-revision".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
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
            deadline_ms: 60_000,
            max_turns: 8,
            max_tool_calls: 16,
            max_output_chars: 24_000,
            max_tokens: 40_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        expires_at: 100_000,
    })
    .unwrap();
    migrated.store_revision += 1;
    migrated.snapshots = vec![run.clone()];
    migrated.manifests = vec![SubagentPrivateRunManifestV2::v2_native(
        &run.run_id,
        &run.generation_id,
        &run.child_id,
        &run.chat_id,
        &run.workspace_id,
        &run.task_preview,
        authority,
    )];
    v2_m.lock().unwrap().contents = Some(serde_json::to_vec(&migrated).unwrap());
    v2_m.lock().unwrap().generation = "f-1-1-1-1-1-1-1-1".to_owned();
    let verified = migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&v1_m) },
        &MemStore { state: Arc::clone(&v2_m) },
        || 5_000,
    )
    .await
    .unwrap();
    assert_eq!(verified.snapshots[0].run_id, "run-native");
    assert_eq!(v2_m.lock().unwrap().writes, 2);
}

/// ts: migration parser enforces the same imported manifest composition as canonical V2
#[tokio::test]
async fn migration_parser_enforces_same_imported_manifest_composition_as_canonical_v2() {
    let v1 = v1_state(vec![v1_snap(SubagentRunState::Completed)]);
    let v2 = empty_state();
    let migrated = migrate_subagent_run_store_v2(
        &MemStore { state: Arc::clone(&v1) },
        &MemStore { state: Arc::clone(&v2) },
        || 3_000,
    )
    .await
    .unwrap();
    assert!(parse_subagent_run_database_v2(&serde_json::to_value(&migrated).unwrap()).is_some());

    let mut bad_task = migrated.clone();
    bad_task.manifests[0].task = "Different task".to_owned();
    assert!(parse_subagent_run_database_v2(&serde_json::to_value(&bad_task).unwrap()).is_none());

    let mut bad_auth_rev = migrated;
    bad_auth_rev.snapshots[0].authority_revision = 1;
    assert!(parse_subagent_run_database_v2(&serde_json::to_value(&bad_auth_rev).unwrap()).is_none());
}
