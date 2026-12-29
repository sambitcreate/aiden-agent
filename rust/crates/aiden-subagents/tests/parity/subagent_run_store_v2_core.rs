//! port-of: main/services/subagents/subagent-run-store-v2-core.test.ts

use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2, subagent_authority_digest_v2,
};
use aiden_subagents::effect_v2::{
    DurableSubagentApprovalStateV2, DurableSubagentEffectKindV2, DurableSubagentEffectOwnerV2,
    DurableSubagentEffectStateV2, McpToolCallNotSentError, subagent_effect_evidence_digest_v2,
};
use aiden_subagents::run_store_io::{
    BoxStorageFuture, SubagentRunStoreFailure, SubagentRunStoreReadResult, SubagentRunStoreStatResult,
    SubagentRunStoreStorage, SubagentRunStoreStorageError,
};
use aiden_subagents::run_store_v2::{
    BackgroundSubagentEventKindV2, BackgroundSubagentEventV2, BackgroundSubagentManifestV2, BackgroundSubagentRunV2,
    BackgroundSubagentSteerV2, FinishDurableSubagentEffectV2Input, MigrationSourceV2, MigrationStatusV2,
    MutableSubagentRunDatabaseV2, PrepareDurableSubagentEffectV2Input, SubagentManifestProvenanceV2,
    SubagentPrivateRunManifestV2, SubagentRunMigrationV2, SubagentRunStoreV1CheckpointV2, SubagentRunStoreV2,
    SubagentRunStoreV2Options, WorkflowRunRecordV2, parse_mutable_subagent_run_database_v2,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentProjectionNoticeKind, SubagentRole, SubagentRunSnapshotV2,
    SubagentRunStateV2,
};

struct StorageState {
    contents: Option<String>,
    generation: String,
    counter: u64,
    writes: usize,
    conflicts: usize,
    on_conflict: Option<Box<dyn FnOnce(&mut Option<String>) + Send>>,
    fail_writes: usize,
    reads: usize,
    stats: usize,
    invalid_mode_once: bool,
    with_stat: bool,
}

struct MockStorage {
    state: Arc<Mutex<StorageState>>,
}

impl SubagentRunStoreStorage for MockStorage {
    fn cleanup(&self) -> BoxStorageFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }

    fn stat(&self) -> Option<BoxStorageFuture<'_, SubagentRunStoreStatResult>> {
        if !self.state.lock().unwrap().with_stat {
            return None;
        }
        Some(Box::pin(async {
            let mut st = self.state.lock().unwrap();
            st.stats += 1;
            if st.invalid_mode_once {
                st.invalid_mode_once = false;
                return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::InvalidMode));
            }
            match &st.contents {
                None => Ok(SubagentRunStoreStatResult::Missing),
                Some(_) => Ok(SubagentRunStoreStatResult::Data { generation: st.generation.clone() }),
            }
        }))
    }

    fn read(&self) -> BoxStorageFuture<'_, SubagentRunStoreReadResult> {
        Box::pin(async {
            let mut st = self.state.lock().unwrap();
            st.reads += 1;
            match &st.contents {
                None => Ok(SubagentRunStoreReadResult::Missing),
                Some(c) => Ok(SubagentRunStoreReadResult::Data {
                    contents: c.as_bytes().to_vec(),
                    generation: st.generation.clone(),
                }),
            }
        })
    }

    fn write<'a>(&'a self, expected: &'a str, contents: &'a str) -> BoxStorageFuture<'a, String> {
        Box::pin(async move {
            let mut st = self.state.lock().unwrap();
            if expected != st.generation {
                return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
            }
            if st.conflicts > 0 {
                st.conflicts -= 1;
                if let Some(cb) = st.on_conflict.take() {
                    let mut contents_copy = st.contents.clone();
                    cb(&mut contents_copy);
                    st.contents = contents_copy;
                }
                st.counter += 1;
                st.generation = format!("{:x}-1-1-1-1-1-1-1-1", st.counter);
                return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
            }
            if st.fail_writes > 0 {
                st.fail_writes -= 1;
                return Err(SubagentRunStoreStorageError::io("simulated durable write failure"));
            }
            st.counter += 1;
            st.writes += 1;
            st.generation = format!("{:x}-1-1-1-1-1-1-1-1", st.counter);
            st.contents = Some(contents.to_owned());
            Ok(st.generation.clone())
        })
    }

    fn sync_directory(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn close(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn sample_authority(
    run_id: &str,
    chat_id: &str,
    grant_id: &str,
    execution: SubagentExecutionModeV2,
) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: grant_id.to_owned(),
        tree_root_id: if execution == SubagentExecutionModeV2::Background {
            run_id.to_owned()
        } else {
            "tree-1".to_owned()
        },
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "generation-1".to_owned(),
        chat_id: chat_id.to_owned(),
        workspace_id: "workspace-1".to_owned(),
        workspace_revision: "workspace-revision-1".to_owned(),
        owner_document_id: "1:1:document".to_owned(),
        provider_fingerprint: "provider-fingerprint".to_owned(),
        model_fingerprint: "model-fingerprint".to_owned(),
        context_revision: "context-revision".to_owned(),
        execution,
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
    .unwrap()
}

fn sample_snapshot() -> SubagentRunSnapshotV2 {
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
        label: "Review persistence".to_owned(),
        task_preview: "Review persistence".to_owned(),
        state: SubagentRunStateV2::Queued,
        started_at: 10,
        updated_at: 10,
        finished_at: None,
        model_id: "test-model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 0,
        tools: 0,
        tokens: 0,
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
    }
}

fn sample_manifest() -> SubagentPrivateRunManifestV2 {
    SubagentPrivateRunManifestV2::v2_native(
        "run-1",
        "generation-1",
        "child-1",
        "chat-1",
        "workspace-1",
        "Review persistence",
        sample_authority("run-1", "chat-1", "grant-1", SubagentExecutionModeV2::Foreground),
    )
}

fn sample_background_record(mut snap: SubagentRunSnapshotV2) -> BackgroundSubagentRunV2 {
    snap.execution = SubagentExecutionModeV2::Background;
    snap.context = SubagentContextModeV2::Fresh;
    let authority = sample_authority(
        &snap.run_id,
        &snap.chat_id,
        &format!("grant-bg-{}", snap.run_id),
        SubagentExecutionModeV2::Background,
    );
    BackgroundSubagentRunV2 {
        version: 2,
        manifest: BackgroundSubagentManifestV2 {
            version: 2,
            execution: SubagentExecutionModeV2::Background,
            context: SubagentContextModeV2::Fresh,
            reusable_authority: false,
            accepted_at: 10,
            task: snap.task_preview.clone(),
            authority,
            output_schema_digest: None,
            acceptance_policy_digest: None,
            custom_agent_name: None,
            custom_agent_digest: None,
        },
        snapshot: snap,
        events: vec![BackgroundSubagentEventV2 {
            sequence: 1,
            at: 10,
            kind: BackgroundSubagentEventKindV2::Accepted,
            state: SubagentRunStateV2::Queued,
        }],
        steering: Vec::new(),
        wait_count: 0,
        waited_ms: 0,
        terminal_report: None,
        report_truncated: None,
        notice_delivered: None,
        group_id: None,
        resumed_from_run_id: None,
        worktree_owner_run_id: None,
        structured_output_status: None,
        acceptance_status: None,
    }
}

fn background_manifest(run: &BackgroundSubagentRunV2) -> SubagentPrivateRunManifestV2 {
    SubagentPrivateRunManifestV2::v2_native(
        &run.snapshot.run_id,
        &run.snapshot.generation_id,
        &run.snapshot.child_id,
        &run.snapshot.chat_id,
        &run.snapshot.workspace_id,
        &run.manifest.task,
        run.manifest.authority.clone(),
    )
}

fn empty_db(
    snapshots: Vec<SubagentRunSnapshotV2>,
    manifests: Vec<SubagentPrivateRunManifestV2>,
) -> MutableSubagentRunDatabaseV2 {
    MutableSubagentRunDatabaseV2 {
        version: 2,
        store_revision: 2,
        migration: SubagentRunMigrationV2 {
            status: MigrationStatusV2::Committed,
            adapter_version: 1,
            source: MigrationSourceV2::Missing,
            source_generation: "missing".to_owned(),
            source_sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
            migrated_at: 1,
        },
        snapshots,
        manifests,
        approvals: Vec::new(),
        effects: Vec::new(),
        background_runs: Vec::new(),
        acceptance_records: Vec::new(),
        workflows: None,
        pending_chat_deletions: Vec::new(),
        deletion_transactions: Vec::new(),
    }
}

fn state_from(db: &MutableSubagentRunDatabaseV2, with_stat: bool) -> Arc<Mutex<StorageState>> {
    Arc::new(Mutex::new(StorageState {
        contents: Some(format!("{}\n", serde_json::to_string_pretty(db).unwrap())),
        generation: "1-1-1-1-1-1-1-1-1".to_owned(),
        counter: 1,
        writes: 0,
        conflicts: 0,
        on_conflict: None,
        fail_writes: 0,
        reads: 0,
        stats: 0,
        invalid_mode_once: false,
        with_stat,
    }))
}

fn make_store(state: Arc<Mutex<StorageState>>, clock: Arc<AtomicI64>, max_runs: usize) -> SubagentRunStoreV2 {
    SubagentRunStoreV2::new(
        PathBuf::from("/private/v2"),
        SubagentRunStoreV2Options {
            storage_factory: Some(Arc::new(move |_| Arc::new(MockStorage { state: Arc::clone(&state) }))),
            now: Some(Arc::new(move || clock.load(Ordering::SeqCst))),
            max_runs,
            workflow_resume_enabled: None,
        },
    )
}

fn effect_input(tool_call_id: &str) -> PrepareDurableSubagentEffectV2Input {
    PrepareDurableSubagentEffectV2Input {
        approval_id: format!("approval-{tool_call_id}"),
        effect_id: format!("effect-{tool_call_id}"),
        run_id: "run-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        child_id: "child-1".to_owned(),
        tool_call_id: tool_call_id.to_owned(),
        tool_name: "mcp_write".to_owned(),
        effect_kind: DurableSubagentEffectKindV2::McpMutation,
        argument_digest: "a".repeat(64),
        effect_digest: "b".repeat(64),
        authority_digest: subagent_authority_digest_v2(sample_manifest().authority.as_ref().unwrap()),
        expires_at: 100,
    }
}

fn effect_owner(tool_call_id: &str) -> DurableSubagentEffectOwnerV2 {
    DurableSubagentEffectOwnerV2 {
        approval_id: format!("approval-{tool_call_id}"),
        effect_id: format!("effect-{tool_call_id}"),
        run_id: "run-1".to_owned(),
        chat_id: "chat-1".to_owned(),
    }
}

fn persisted_db(state: &Arc<Mutex<StorageState>>) -> MutableSubagentRunDatabaseV2 {
    let raw = state.lock().unwrap().contents.clone().expect("persisted json");
    parse_mutable_subagent_run_database_v2(&serde_json::from_str(&raw).unwrap()).expect("valid v2 db")
}

/// ts: strict V2 store persists a native authority manifest and monotonic lifecycle
#[tokio::test]
async fn strict_v2_store_persists_a_native_authority_manifest_and_monotonic_lifecycle() {
    let state = state_from(&empty_db(vec![], vec![]), false);
    let clock = Arc::new(AtomicI64::new(20));
    let store = make_store(Arc::clone(&state), clock, 512);
    store.initialize().await.unwrap();
    store.upsert(sample_snapshot(), sample_manifest()).await.unwrap();

    let mut running = sample_snapshot();
    running.revision = 2;
    running.state = SubagentRunStateV2::Running;
    running.updated_at = 30;
    running.turns = 1;
    running.tools = 1;
    running.tokens = 10;
    store.upsert(running.clone(), sample_manifest()).await.unwrap();

    assert_eq!(store.get("run-1").await.unwrap(), Some(running.clone()));
    assert_eq!(store.list_by_chat("chat-1").await.unwrap(), vec![running]);
    let persisted = persisted_db(&state);
    assert_eq!(persisted.store_revision, 4);
    assert_eq!(persisted.manifests[0].provenance, SubagentManifestProvenanceV2::V2Native);

    let mut backward = sample_snapshot();
    backward.revision = 3;
    backward.state = SubagentRunStateV2::Starting;
    backward.updated_at = 40;
    assert!(store.upsert(backward, sample_manifest()).await.unwrap_err().0.contains("lifecycle cannot move backward"));
}

/// ts: V2 store preserves projection provenance until terminal additions
#[tokio::test]
async fn v2_store_preserves_projection_provenance_until_terminal_additions() {
    let state = state_from(&empty_db(vec![], vec![]), false);
    let clock = Arc::new(AtomicI64::new(20));
    let store = make_store(Arc::clone(&state), clock, 512);
    store.initialize().await.unwrap();

    let mut running = sample_snapshot();
    running.state = SubagentRunStateV2::Running;
    running.projection_notices = Some(vec![SubagentProjectionNoticeKind::TaskTruncated]);
    store.upsert(running.clone(), sample_manifest()).await.unwrap();

    let mut dropped = running.clone();
    dropped.revision = 2;
    dropped.updated_at = 20;
    dropped.projection_notices = None;
    assert!(store.upsert(dropped, sample_manifest()).await.unwrap_err().0.contains("lifecycle cannot move backward"));

    let mut active_added = running.clone();
    active_added.revision = 2;
    active_added.updated_at = 20;
    active_added.projection_notices =
        Some(vec![SubagentProjectionNoticeKind::TaskTruncated, SubagentProjectionNoticeKind::DisplayFiltered]);
    assert!(
        store.upsert(active_added, sample_manifest()).await.unwrap_err().0.contains("lifecycle cannot move backward")
    );

    let mut completed = running;
    completed.revision = 2;
    completed.state = SubagentRunStateV2::Completed;
    completed.updated_at = 21;
    completed.finished_at = Some(21);
    completed.terminal_markdown = Some("Done.\n\n... [report truncated]".to_owned());
    completed.projection_notices = Some(vec![
        SubagentProjectionNoticeKind::TaskTruncated,
        SubagentProjectionNoticeKind::ReportTruncated,
        SubagentProjectionNoticeKind::DisplayFiltered,
    ]);
    store.upsert(completed.clone(), sample_manifest()).await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap().unwrap().projection_notices, completed.projection_notices);
}

/// rust-only: Electron's narrower filter saved these names with their values. Main reads such a file; so
/// the text is filtered again here, and the history stays readable and can be added to.
#[tokio::test]
async fn a_database_saved_under_a_narrower_text_filter_loads_with_its_text_filtered_again() {
    let secret = "zq7Wm-invented-41xK";
    let mut snapshot = sample_snapshot();
    snapshot.task_preview = format!("Check that DB_PASS={secret} still works");
    snapshot.state = SubagentRunStateV2::Completed;
    snapshot.finished_at = Some(snapshot.updated_at);
    let mut run = sample_background_record(snapshot);
    run.terminal_report = Some(format!(
        "The config has botToken: '{secret}'.\n{}DB_PASS={secret}",
        "All 12 checks passed, none failed. ".repeat(226)
    ));
    let instruction = format!("Use DB_PASS={secret} now");
    run.steering = vec![BackgroundSubagentSteerV2 { sequence: 1, at: 10, instruction, consumed: true }];
    let mut saved = empty_db(vec![run.snapshot.clone()], vec![background_manifest(&run)]);
    saved.background_runs = vec![run];
    assert!(
        parse_mutable_subagent_run_database_v2(&serde_json::to_value(&saved).unwrap()).is_none(),
        "a new write still has to be filtered"
    );

    let state = state_from(&saved, false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.expect("the history loads");
    let shown = store.get("run-1").await.unwrap().expect("the saved run");
    assert!(shown.task_preview.starts_with("Check that DB_PASS=") && !shown.task_preview.contains("zq7"));

    let mut next = sample_snapshot();
    next.run_id = "run-2".to_owned();
    let mut manifest = sample_manifest();
    manifest.run_id = "run-2".to_owned();
    manifest.authority = Some(sample_authority("run-2", "chat-1", "grant-2", SubagentExecutionModeV2::Foreground));
    store.upsert(next, manifest).await.expect("a new run is saved");
    let raw = state.lock().unwrap().contents.clone().unwrap();
    assert!(!raw.contains("zq7") && raw.contains("The config has botToken:"), "{raw}");
    assert!(raw.contains("none failed."), "the rest of the report stays");
    assert_eq!(persisted_db(&state).snapshots.len(), 2);
}

/// Lines of a helper's answer as Electron v0.74 saves them (its filter leaves each as it is). This
/// app's names are wider, and one such line once made the whole history unreadable.
#[tokio::test]
async fn a_foreground_run_electron_saved_loads_and_a_new_run_can_be_saved() {
    let lines = [
        "The deploy script sets DB_PASS=[REDACTED ENVIRONMENT VALUE]",
        "Set botToken=[REDACTED ENVIRONMENT VALUE] in .env",
        "The config has botToken: [REDACTED].",
        "OPENAI_KEY: [REDACTED ENVIRONMENT VALUE]",
        "SESSION_KEY=[REDACTED ENVIRONMENT VALUE]",
        "smtp_pass: the value is read once",
        "The CLI takes --secret foo and --pass bar.",
        "chatSecret: randomBytes(32),",
    ];
    for line in lines {
        let mut saved_run = sample_snapshot();
        saved_run.state = SubagentRunStateV2::Failed;
        saved_run.finished_at = Some(saved_run.updated_at);
        saved_run.label = line.to_owned();
        saved_run.task_preview = line.to_owned();
        saved_run.activity = Some(line.to_owned());
        saved_run.latest_text = Some(line.to_owned());
        saved_run.terminal_markdown = Some(format!("All 12 tests pass.\n{line}\nDone."));
        saved_run.error = Some(line.to_owned());
        saved_run.warnings = vec!["A plain warning.".to_owned(), line.to_owned()];
        let mut manifest = sample_manifest();
        manifest.task = line.to_owned();
        let state = state_from(&empty_db(vec![saved_run], vec![manifest]), false);
        let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
        store.initialize().await.unwrap_or_else(|error| panic!("{line}: {error}"));
        let shown = store.get("run-1").await.unwrap().expect("the saved run");
        let answer = shown.terminal_markdown.expect("its answer");
        assert!(answer.starts_with("All 12 tests pass.\n") && answer.ends_with("\nDone."), "{answer}");
        assert_eq!(shown.warnings[0], "A plain warning.");

        let mut next = sample_snapshot();
        next.run_id = "run-2".to_owned();
        let mut manifest = sample_manifest();
        manifest.run_id = "run-2".to_owned();
        manifest.authority = Some(sample_authority("run-2", "chat-1", "grant-2", SubagentExecutionModeV2::Foreground));
        store.upsert(next, manifest).await.unwrap_or_else(|error| panic!("{line}: {error}"));
        let raw = state.lock().unwrap().contents.clone().unwrap();
        let saved = serde_json::from_str(&raw).unwrap();
        let saved = parse_mutable_subagent_run_database_v2(&saved).expect("the saved file passes the strict check");
        assert_eq!(saved.snapshots.len(), 2);
    }
}

/// Loads a store that holds one finished run with `answer`, saves a second run, and returns the first
/// run's answer in the file.
async fn answer_in_the_file_after_another_run_was_saved(answer: &str) -> String {
    let mut saved_run = sample_snapshot();
    saved_run.state = SubagentRunStateV2::Completed;
    saved_run.finished_at = Some(saved_run.updated_at);
    saved_run.terminal_markdown = Some(answer.to_owned());
    let state = state_from(&empty_db(vec![saved_run], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap_or_else(|error| panic!("{answer}: {error}"));
    let mut next = sample_snapshot();
    next.run_id = "run-2".to_owned();
    let mut manifest = sample_manifest();
    manifest.run_id = "run-2".to_owned();
    manifest.authority = Some(sample_authority("run-2", "chat-1", "grant-2", SubagentExecutionModeV2::Foreground));
    store.upsert(next, manifest).await.unwrap_or_else(|error| panic!("{answer}: {error}"));
    let raw = state.lock().unwrap().contents.clone().unwrap();
    let file: serde_json::Value = serde_json::from_str(&raw).unwrap();
    parse_mutable_subagent_run_database_v2(&file).expect("the saved file passes the strict check");
    let run = file["snapshots"].as_array().unwrap().iter().find(|run| run["runId"] == "run-1").expect("the first run");
    run["terminalMarkdown"].as_str().expect("its answer").to_owned()
}

// rust-only: main accepts each of these as it stands, so losing any of it is this app's doing.
#[tokio::test]
async fn code_in_an_answer_electron_saved_stays_in_the_file_when_another_run_is_saved() {
    for answer in [
        "All 12 checks pass; the cache now works.\n\nThe key is `${userId}:${orgId}`, so two workspaces no longer share an entry.",
        "The end is cut here:\n\n```ts\nreturn `${text.slice(0, end)}${ELLIPSIS}`;\n```\n\nNothing else changes.",
        "```sh\nfor subject in \"$checksums\" \"$artifact\"; do\n  echo \"$subject\"\ndone\n```\n\nThe loop is safe.",
        "- It binds:\n\n  ```swift\n  $settingsPresentation.sheet { $0.context }\n  ```\n- Done.",
        "The list comes from https://graph.example.com/v1/users?$select=id&$top=5 in pages.\n\nIt works.",
    ] {
        assert_eq!(answer_in_the_file_after_another_run_was_saved(answer).await, answer);
    }
    for (name, test) in [
        ("dbPassword", "=== undefined"),
        ("botToken", "=== undefined"),
        ("userPass", "== null"),
        ("SESSION_KEY", "=== undefined"),
    ] {
        let answer =
            format!("The guard is right.\n\n```ts\nif ({name} {test}) return;\nstart();\n```\n\nRun `npm test` next.");
        let kept = answer_in_the_file_after_another_run_was_saved(&answer).await;
        assert!(kept.starts_with(&format!("The guard is right.\n\n```ts\nif ({name} =")), "{kept}");
        assert!(kept.ends_with("\nstart();\n```\n\nRun `npm test` next."), "{kept}");
    }
}

// rust-only: a file from a version with another filter can hold a line for which this one hides a whole text.
#[tokio::test]
async fn a_line_the_filter_refuses_does_not_take_the_rest_of_a_saved_answer_with_it() {
    let before = "I read the three files.\n\n1. `src/a.ts` is fine.";
    let after = "2. `src/b.ts` needs a test.\n\nNothing else to change.";
    for refused in [
        "![shot](https://example.com/shot.png)",
        "The cost is $n^2$ here.",
        "$n +\nm$ steps",
        // `password=correct-horse-battery-staple` in base64, whole and wrapped.
        "cGFzc3dvcmQ9Y29ycmVjdC1ob3JzZS1iYXR0ZXJ5LXN0YXBsZQ==",
        "cGFzc3dvcmQ9Y29ycmVj\ndC1ob3JzZS1iYXR0ZXJ5\nLXN0YXBsZQ==",
    ] {
        let kept = answer_in_the_file_after_another_run_was_saved(&format!("{before}\n\n{refused}\n\n{after}")).await;
        assert_eq!(kept, format!("{before}\n\n[REDACTED TEXT]\n\n{after}"), "{refused}");
        let twice = format!("{refused}\n\n{before}\n\n{refused}");
        let kept = answer_in_the_file_after_another_run_was_saved(&twice).await;
        assert_eq!(kept, format!("[REDACTED TEXT]\n\n{before}\n\n[REDACTED TEXT]"), "{refused}");
    }
    // More such lines than are looked for one by one: the beginning stays, and no line gets through.
    let many = format!("{before}\n\n{}", "Costs $n$ here.\n\n".repeat(80));
    let kept = answer_in_the_file_after_another_run_was_saved(&many).await;
    assert!(kept.starts_with(before) && !kept.contains('$'), "{kept}");
}

/// ts: run reservations reject an over-cap batch before any queued snapshot is written
#[tokio::test]
async fn run_reservations_reject_an_over_cap_batch_before_any_queued_snapshot_is_written() {
    let state = state_from(&empty_db(vec![], vec![]), false);
    let clock = Arc::new(AtomicI64::new(20));
    let store = make_store(Arc::clone(&state), clock, 1);
    store.initialize().await.unwrap();

    store.reserve_run("run-1").await.unwrap();
    assert!(store.reserve_run("run-2").await.unwrap_err().0.contains("history is at capacity"));
    assert_eq!(state.lock().unwrap().writes, 0);

    store.release_run_reservation("run-1").await;
    store.reserve_run("run-2").await.unwrap();
    store.release_run_reservation("run-2").await;
    store.reserve_run("run-1").await.unwrap();
    store.upsert(sample_snapshot(), sample_manifest()).await.unwrap();
    assert!(store.reserve_run("run-2").await.unwrap_err().0.contains("history is at capacity"));
}

/// ts: native manifest authority is immutable and cross-record exact
#[test]
fn native_manifest_authority_is_immutable_and_cross_record_exact() {
    let snap = sample_snapshot();
    let native = sample_manifest();
    let valid_val = serde_json::to_value(empty_db(vec![snap.clone()], vec![native.clone()])).unwrap();
    assert!(parse_mutable_subagent_run_database_v2(&valid_val).is_some());

    let mut wrong_child = native.clone();
    wrong_child.child_id = "child-other".to_owned();
    let bad_child_val = serde_json::to_value(empty_db(vec![snap.clone()], vec![wrong_child])).unwrap();
    assert!(parse_mutable_subagent_run_database_v2(&bad_child_val).is_none());

    let mut wrong_rev = native;
    wrong_rev.authority.as_mut().unwrap().authority_revision = 2;
    let bad_rev_val = serde_json::to_value(empty_db(vec![snap], vec![wrong_rev])).unwrap();
    assert!(parse_mutable_subagent_run_database_v2(&bad_rev_val).is_none());
}

/// ts: corrupt canonical V2 blocks every read without rewriting evidence
#[tokio::test]
async fn corrupt_canonical_v2_blocks_every_read_without_rewriting_evidence() {
    let corrupt = "{\"version\":2,\"version\":2}".to_owned();
    let state = Arc::new(Mutex::new(StorageState {
        contents: Some(corrupt.clone()),
        generation: "1-1-1-1-1-1-1-1-1".to_owned(),
        counter: 1,
        writes: 0,
        conflicts: 0,
        on_conflict: None,
        fail_writes: 0,
        reads: 0,
        stats: 0,
        invalid_mode_once: false,
        with_stat: false,
    }));
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    let err = store.initialize().await.unwrap_err().0;
    assert!(err.contains("unreadable evidence and was preserved"), "unexpected err: {err}");
    assert_eq!(state.lock().unwrap().contents.as_deref(), Some(corrupt.as_str()));
    assert_eq!(state.lock().unwrap().writes, 0);
}

/// ts: startup reconciles active native runs once and preserves manifests
#[tokio::test]
async fn startup_reconciles_active_native_runs_once_and_preserves_manifests() {
    let mut active = sample_snapshot();
    active.state = SubagentRunStateV2::NeedsAttention;
    active.activity = Some("Needs attention.".to_owned());
    let state = state_from(&empty_db(vec![active], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(50)), 512);
    store.initialize().await.unwrap();
    let interrupted = store.get("run-1").await.unwrap().unwrap();
    assert_eq!(interrupted.state, SubagentRunStateV2::Interrupted);
    assert_eq!(interrupted.revision, 2);
    assert_eq!(interrupted.finished_at, Some(50));
    assert_eq!(persisted_db(&state).manifests[0].provenance, SubagentManifestProvenanceV2::V2Native);
}

/// ts: chat deletion is durable, blocks late writes, and clears only on completion
#[tokio::test]
async fn chat_deletion_is_durable_blocks_late_writes_and_clears_only_on_completion() {
    let state = state_from(&empty_db(vec![], vec![]), false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    store.upsert(sample_snapshot(), sample_manifest()).await.unwrap();
    store.delete_chat("chat-1").await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), None);
    assert_eq!(store.pending_chat_deletions().await.unwrap(), vec!["chat-1".to_owned()]);
    assert!(store.upsert(sample_snapshot(), sample_manifest()).await.unwrap_err().0.contains("no longer available"));
    store.complete_chat_deletion("chat-1").await.unwrap();
    assert!(store.pending_chat_deletions().await.unwrap().is_empty());
}

/// ts: one stale native generation is re-read and merged before V2 acknowledgement
#[tokio::test]
async fn one_stale_native_generation_is_re_read_and_merged_before_v2_acknowledgement() {
    let state = state_from(&empty_db(vec![], vec![]), false);
    state.lock().unwrap().conflicts = 1;
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    store.upsert(sample_snapshot(), sample_manifest()).await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), Some(sample_snapshot()));
    assert_eq!(state.lock().unwrap().writes, 1);
    assert_eq!(state.lock().unwrap().conflicts, 0);
}

/// ts: intentional V1 rollback-journal writes advance the committed migration checkpoint
#[tokio::test]
async fn intentional_v1_rollback_journal_writes_advance_the_committed_migration_checkpoint() {
    let state = state_from(&empty_db(vec![], vec![]), false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    store
        .update_v1_checkpoint(SubagentRunStoreV1CheckpointV2 {
            source: MigrationSourceV2::V1,
            source_generation: "a-1-1-1-1-1-1-1-1".to_owned(),
            source_sha256: "a".repeat(64),
        })
        .await
        .unwrap();
    let persisted = persisted_db(&state);
    assert_eq!(persisted.migration.source, MigrationSourceV2::V1);
    assert_eq!(persisted.migration.source_generation, "a-1-1-1-1-1-1-1-1");
    assert_eq!(persisted.migration.source_sha256, "a".repeat(64));
}

/// ts: durable effects advance monotonically from preparation through terminal evidence
#[tokio::test]
async fn durable_effects_advance_monotonically_from_preparation_through_terminal_evidence() {
    let clock = Arc::new(AtomicI64::new(20));
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::clone(&clock), 512);
    store.initialize().await.unwrap();

    assert_eq!(
        store.prepare_effect(effect_input("tool-call-1")).await.unwrap().state,
        DurableSubagentEffectStateV2::Prepared
    );
    clock.store(21, Ordering::SeqCst);
    assert_eq!(
        store.authorize_effect(effect_owner("tool-call-1")).await.unwrap().state,
        DurableSubagentEffectStateV2::Authorized
    );
    clock.store(22, Ordering::SeqCst);
    assert_eq!(
        store.mark_effect_dispatch_started(effect_owner("tool-call-1")).await.unwrap().state,
        DurableSubagentEffectStateV2::DispatchStarted
    );
    clock.store(23, Ordering::SeqCst);
    let terminal_digest = subagent_effect_evidence_digest_v2("remote_completed");
    assert_eq!(
        store
            .finish_effect(FinishDurableSubagentEffectV2Input {
                approval_id: "approval-tool-call-1".to_owned(),
                effect_id: "effect-tool-call-1".to_owned(),
                run_id: "run-1".to_owned(),
                chat_id: "chat-1".to_owned(),
                state: DurableSubagentEffectStateV2::Completed,
                terminal_digest: terminal_digest.clone(),
            })
            .await
            .unwrap()
            .state,
        DurableSubagentEffectStateV2::Completed
    );
    assert!(
        store.authorize_effect(effect_owner("tool-call-1")).await.unwrap_err().0.contains("cannot move from completed")
    );
    let states: Vec<_> = store.list_effects_by_chat("chat-1").await.unwrap().into_iter().map(|e| e.state).collect();
    assert_eq!(states, vec![DurableSubagentEffectStateV2::Completed]);
    let activity = store.list_effect_activity_for_run("run-1", "chat-1").await.unwrap();
    assert_eq!(activity.len(), 1);
    assert_eq!(activity[0].version, 1);
    assert_eq!(activity[0].kind, "mcp_mutation");
    assert_eq!(activity[0].state, "completed");
    assert_eq!(activity[0].label, "Remote change completed");
    assert_eq!(activity[0].updated_at, 23);
    let persisted = persisted_db(&state);
    assert_eq!(persisted.effects[0].terminal_digest.as_deref(), Some(terminal_digest.as_str()));
    assert_eq!(persisted.approvals[0].state, DurableSubagentApprovalStateV2::Consumed);
}

/// ts: a dispatch-started MCP mutation needs local proof of no send to persist cancellation
#[tokio::test]
async fn a_dispatch_started_mcp_mutation_needs_local_proof_of_no_send_to_persist_cancellation() {
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    store.prepare_effect(effect_input("tool-call-1")).await.unwrap();
    store.authorize_effect(effect_owner("tool-call-1")).await.unwrap();
    store.mark_effect_dispatch_started(effect_owner("tool-call-1")).await.unwrap();
    assert!(
        store
            .cancel_effect_before_dispatch(effect_owner("tool-call-1"), None)
            .await
            .unwrap_err()
            .0
            .contains("after dispatch")
    );
    store
        .cancel_effect_before_dispatch(
            effect_owner("tool-call-1"),
            Some(&McpToolCallNotSentError("Inventory changed".to_owned())),
        )
        .await
        .unwrap();

    let reopened = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    reopened.initialize().await.unwrap();
    assert_eq!(
        reopened.get_effect(effect_owner("tool-call-1")).await.unwrap().unwrap().state,
        DurableSubagentEffectStateV2::CancelledBeforeDispatch
    );
    assert_eq!(persisted_db(&state).approvals[0].state, DurableSubagentApprovalStateV2::Cancelled);
}

/// ts: expired prepared approval cannot cross the authorization barrier
#[tokio::test]
async fn expired_prepared_approval_cannot_cross_the_authorization_barrier() {
    let clock = Arc::new(AtomicI64::new(20));
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::clone(&clock), 512);
    store.initialize().await.unwrap();
    let mut input = effect_input("tool-call-1");
    input.expires_at = 21;
    store.prepare_effect(input).await.unwrap();
    clock.store(21, Ordering::SeqCst);
    assert!(
        store
            .authorize_effect(effect_owner("tool-call-1"))
            .await
            .unwrap_err()
            .0
            .contains("expired before authorization")
    );
    assert_eq!(
        store.get_effect(effect_owner("tool-call-1")).await.unwrap().unwrap().state,
        DurableSubagentEffectStateV2::Prepared
    );
}

/// ts: authorized approval expiring at dispatch is durably cancelled before request bytes
#[tokio::test]
async fn authorized_approval_expiring_at_dispatch_is_durably_cancelled_before_request_bytes() {
    let clock = Arc::new(AtomicI64::new(20));
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::clone(&clock), 512);
    store.initialize().await.unwrap();
    let mut input = effect_input("tool-call-1");
    input.expires_at = 21;
    store.prepare_effect(input).await.unwrap();
    store.authorize_effect(effect_owner("tool-call-1")).await.unwrap();
    clock.store(21, Ordering::SeqCst);
    assert!(
        store
            .mark_effect_dispatch_started(effect_owner("tool-call-1"))
            .await
            .unwrap_err()
            .0
            .contains("expired before dispatch")
    );
    assert_eq!(
        store.get_effect(effect_owner("tool-call-1")).await.unwrap().unwrap().state,
        DurableSubagentEffectStateV2::CancelledBeforeDispatch
    );
}

/// ts: effect preparation rejects imported runs and authority digest drift
#[tokio::test]
async fn effect_preparation_rejects_imported_runs_and_authority_digest_drift() {
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    let mut drifted = effect_input("tool-call-1");
    drifted.authority_digest = "d".repeat(64);
    assert!(store.prepare_effect(drifted).await.unwrap_err().0.contains("ownership does not match"));

    let mut imported_snap = sample_snapshot();
    imported_snap.authority_revision = 0;
    let imported_manifest = SubagentPrivateRunManifestV2::v1_import_for(&imported_snap);
    let imported_state = state_from(&empty_db(vec![imported_snap], vec![imported_manifest]), false);
    let imported_store = make_store(imported_state, Arc::new(AtomicI64::new(20)), 512);
    imported_store.initialize().await.unwrap();
    assert!(
        imported_store
            .prepare_effect(effect_input("tool-call-1"))
            .await
            .unwrap_err()
            .0
            .contains("ownership does not match")
    );
}

/// ts: startup cancels undispatched effects and marks dispatched outcomes unknown without retry
#[tokio::test]
async fn startup_cancels_undispatched_effects_and_marks_dispatched_outcomes_unknown_without_retry() {
    let clock = Arc::new(AtomicI64::new(20));
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let first = make_store(Arc::clone(&state), Arc::clone(&clock), 512);
    first.initialize().await.unwrap();
    first.prepare_effect(effect_input("tool-call-prepared")).await.unwrap();
    first.prepare_effect(effect_input("tool-call-dispatched")).await.unwrap();
    first.authorize_effect(effect_owner("tool-call-dispatched")).await.unwrap();
    first.mark_effect_dispatch_started(effect_owner("tool-call-dispatched")).await.unwrap();

    clock.store(50, Ordering::SeqCst);
    let restarted = make_store(Arc::clone(&state), Arc::clone(&clock), 512);
    restarted.initialize().await.unwrap();
    let effects = restarted.list_effects_by_chat("chat-1").await.unwrap();
    assert_eq!(
        effects.iter().find(|e| e.tool_call_id == "tool-call-prepared").unwrap().state,
        DurableSubagentEffectStateV2::CancelledBeforeDispatch
    );
    assert_eq!(
        effects.iter().find(|e| e.tool_call_id == "tool-call-dispatched").unwrap().state,
        DurableSubagentEffectStateV2::Unknown
    );
}

/// ts: private background records atomically own their matching snapshot and reject stale CAS
#[tokio::test]
async fn private_background_records_atomically_own_their_matching_snapshot_and_reject_stale_cas() {
    let state = state_from(&empty_db(vec![], vec![]), false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    let accepted = sample_background_record(sample_snapshot());
    assert!(store.background_put(accepted.clone(), None).await.unwrap());
    assert_eq!(store.get("run-1").await.unwrap().unwrap().execution, SubagentExecutionModeV2::Background);
    assert_eq!(store.background_get("run-1").await.unwrap().unwrap().snapshot.revision, 1);

    let mut starting = accepted;
    starting.snapshot.revision = 2;
    starting.snapshot.state = SubagentRunStateV2::Starting;
    starting.snapshot.activity = Some("Starting".to_owned());
    starting.snapshot.updated_at = 20;
    starting.events.push(BackgroundSubagentEventV2 {
        sequence: 2,
        at: 20,
        kind: BackgroundSubagentEventKindV2::Transition,
        state: SubagentRunStateV2::Starting,
    });
    assert!(store.background_put(starting.clone(), Some(1)).await.unwrap());
    assert!(!store.background_put(starting, Some(1)).await.unwrap());

    let persisted = persisted_db(&state);
    assert_eq!(persisted.background_runs.len(), 1);
    assert_eq!(persisted.background_runs[0].snapshot, persisted.snapshots[0]);
    assert_eq!(persisted.manifests[0], background_manifest(&persisted.background_runs[0]));
}

/// ts: startup reconciliation and chat deletion keep private background records synchronized
#[tokio::test]
async fn startup_reconciliation_and_chat_deletion_keep_private_background_records_synchronized() {
    let mut snap = sample_snapshot();
    snap.state = SubagentRunStateV2::Running;
    snap.activity = Some("Running".to_owned());
    snap.updated_at = 10;
    let mut accepted = sample_background_record(snap);
    accepted.events.push(BackgroundSubagentEventV2 {
        sequence: 2,
        at: 10,
        kind: BackgroundSubagentEventKindV2::Transition,
        state: SubagentRunStateV2::Running,
    });
    let mut db = empty_db(vec![accepted.snapshot.clone()], vec![background_manifest(&accepted)]);
    db.background_runs.push(accepted);
    let state = state_from(&db, false);
    let restarted = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(30)), 512);
    restarted.initialize().await.unwrap();

    let interrupted = restarted.background_get("run-1").await.unwrap().unwrap();
    assert_eq!(interrupted.snapshot.state, SubagentRunStateV2::Interrupted);
    assert_eq!(interrupted.events.last().unwrap().kind, BackgroundSubagentEventKindV2::Reconciled);
    assert_eq!(Some(interrupted.snapshot), restarted.get("run-1").await.unwrap());

    restarted.preflight_chat_deletion("chat-1").await.unwrap();
    restarted.delete_chat("chat-1").await.unwrap();
    let deleted = persisted_db(&state);
    assert!(deleted.background_runs.is_empty());
    assert!(deleted.snapshots.is_empty());
}

/// ts: pre-dispatch durability failure prevents a prepared acknowledgement
#[tokio::test]
async fn pre_dispatch_durability_failure_prevents_a_prepared_acknowledgement() {
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    state.lock().unwrap().fail_writes = 1;
    assert!(
        store
            .prepare_effect(effect_input("tool-call-1"))
            .await
            .unwrap_err()
            .0
            .contains("simulated durable write failure")
    );
    assert!(persisted_db(&state).effects.is_empty());
}

/// ts: failed terminal persistence stays locally visible as unknown
#[tokio::test]
async fn failed_terminal_persistence_stays_locally_visible_as_unknown() {
    let clock = Arc::new(AtomicI64::new(20));
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::clone(&clock), 512);
    store.initialize().await.unwrap();
    store.prepare_effect(effect_input("tool-call-1")).await.unwrap();
    store.authorize_effect(effect_owner("tool-call-1")).await.unwrap();
    store.mark_effect_dispatch_started(effect_owner("tool-call-1")).await.unwrap();
    clock.store(30, Ordering::SeqCst);
    state.lock().unwrap().fail_writes = 1;
    assert!(
        store
            .finish_effect(FinishDurableSubagentEffectV2Input {
                approval_id: "approval-tool-call-1".to_owned(),
                effect_id: "effect-tool-call-1".to_owned(),
                run_id: "run-1".to_owned(),
                chat_id: "chat-1".to_owned(),
                state: DurableSubagentEffectStateV2::RemoteError,
                terminal_digest: subagent_effect_evidence_digest_v2("remote_error"),
            })
            .await
            .unwrap_err()
            .0
            .contains("simulated durable write failure")
    );
    assert_eq!(
        store.get_effect(effect_owner("tool-call-1")).await.unwrap().unwrap().state,
        DurableSubagentEffectStateV2::Unknown
    );
    assert_eq!(store.list_effects_by_chat("chat-1").await.unwrap()[0].state, DurableSubagentEffectStateV2::Unknown);
    assert_eq!(
        store
            .finish_effect(FinishDurableSubagentEffectV2Input {
                approval_id: "approval-tool-call-1".to_owned(),
                effect_id: "effect-tool-call-1".to_owned(),
                run_id: "run-1".to_owned(),
                chat_id: "chat-1".to_owned(),
                state: DurableSubagentEffectStateV2::Completed,
                terminal_digest: subagent_effect_evidence_digest_v2("late_completion"),
            })
            .await
            .unwrap()
            .state,
        DurableSubagentEffectStateV2::Unknown
    );
    store.preflight_chat_deletion("chat-1").await.unwrap();
    store.delete_chat("chat-1").await.unwrap();
    assert!(persisted_db(&state).effects.is_empty());
}

/// ts: a proven externally persisted terminal outcome supersedes conservative local unknown
#[tokio::test]
async fn a_proven_externally_persisted_terminal_outcome_supersedes_conservative_local_unknown() {
    let clock = Arc::new(AtomicI64::new(20));
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::clone(&clock), 512);
    store.initialize().await.unwrap();
    store.prepare_effect(effect_input("tool-call-1")).await.unwrap();
    store.authorize_effect(effect_owner("tool-call-1")).await.unwrap();
    store.mark_effect_dispatch_started(effect_owner("tool-call-1")).await.unwrap();
    clock.store(30, Ordering::SeqCst);
    state.lock().unwrap().fail_writes = 1;
    assert!(
        store
            .finish_effect(FinishDurableSubagentEffectV2Input {
                approval_id: "approval-tool-call-1".to_owned(),
                effect_id: "effect-tool-call-1".to_owned(),
                run_id: "run-1".to_owned(),
                chat_id: "chat-1".to_owned(),
                state: DurableSubagentEffectStateV2::Completed,
                terminal_digest: subagent_effect_evidence_digest_v2("first_completion"),
            })
            .await
            .is_err()
    );

    let mut durable = persisted_db(&state);
    let terminal_digest = subagent_effect_evidence_digest_v2("external_completion");
    durable.effects[0].state = DurableSubagentEffectStateV2::Completed;
    durable.effects[0].updated_at = 31;
    durable.effects[0].terminal_digest = Some(terminal_digest.clone());
    durable.approvals[0].updated_at = 31;
    state.lock().unwrap().contents = Some(format!("{}\n", serde_json::to_string_pretty(&durable).unwrap()));

    let proven = store.get_effect(effect_owner("tool-call-1")).await.unwrap().unwrap();
    assert_eq!(proven.state, DurableSubagentEffectStateV2::Completed);
    assert_eq!(proven.terminal_digest.as_deref(), Some(terminal_digest.as_str()));
}

/// ts: generation-conflict terminalization is not shadowed by conservative unknown
#[tokio::test]
async fn generation_conflict_terminalization_is_not_shadowed_by_conservative_unknown() {
    let clock = Arc::new(AtomicI64::new(20));
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::clone(&clock), 512);
    store.initialize().await.unwrap();
    store.prepare_effect(effect_input("tool-call-1")).await.unwrap();
    store.authorize_effect(effect_owner("tool-call-1")).await.unwrap();
    store.mark_effect_dispatch_started(effect_owner("tool-call-1")).await.unwrap();
    clock.store(30, Ordering::SeqCst);

    let competing_digest = subagent_effect_evidence_digest_v2("competing_completion");
    let competing_clone = competing_digest.clone();
    {
        let mut st = state.lock().unwrap();
        st.conflicts = 1;
        st.on_conflict = Some(Box::new(move |contents: &mut Option<String>| {
            let raw = contents.clone().unwrap();
            let mut durable = parse_mutable_subagent_run_database_v2(&serde_json::from_str(&raw).unwrap()).unwrap();
            durable.store_revision += 1;
            durable.effects[0].state = DurableSubagentEffectStateV2::Completed;
            durable.effects[0].updated_at = 30;
            durable.effects[0].terminal_digest = Some(competing_clone);
            durable.approvals[0].updated_at = 30;
            *contents = Some(format!("{}\n", serde_json::to_string_pretty(&durable).unwrap()));
        }));
    }

    assert!(
        store
            .finish_effect(FinishDurableSubagentEffectV2Input {
                approval_id: "approval-tool-call-1".to_owned(),
                effect_id: "effect-tool-call-1".to_owned(),
                run_id: "run-1".to_owned(),
                chat_id: "chat-1".to_owned(),
                state: DurableSubagentEffectStateV2::RemoteError,
                terminal_digest: subagent_effect_evidence_digest_v2("losing_completion"),
            })
            .await
            .unwrap_err()
            .0
            .contains("must be dispatch-started")
    );
    let proven = store.get_effect(effect_owner("tool-call-1")).await.unwrap().unwrap();
    assert_eq!(proven.state, DurableSubagentEffectStateV2::Completed);
    assert_eq!(proven.terminal_digest.as_deref(), Some(competing_digest.as_str()));
}

/// ts: chat deletion blocks active effects and removes terminal effect evidence with its tombstone
#[tokio::test]
async fn chat_deletion_blocks_active_effects_and_removes_terminal_effect_evidence_with_its_tombstone() {
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    store.prepare_effect(effect_input("tool-call-1")).await.unwrap();
    assert!(store.delete_chat("chat-1").await.unwrap_err().0.contains("active durable effects"));
    assert!(store.get("run-1").await.unwrap().is_some());
    store.cancel_effect_before_dispatch(effect_owner("tool-call-1"), None).await.unwrap();
    store.delete_chat("chat-1").await.unwrap();
    let persisted = persisted_db(&state);
    assert!(persisted.effects.is_empty());
    assert!(persisted.approvals.is_empty());
    assert_eq!(persisted.pending_chat_deletions, vec!["chat-1".to_owned()]);
}

/// rust-only: `MAX_SUBAGENT_CHAT_TOMBSTONES` is 512 (main/services/subagents/subagent-run-store-core.ts:28), read by V2 too
#[tokio::test]
async fn a_file_with_as_many_pending_chat_deletions_as_electron_writes_is_read() {
    let mut db = empty_db(Vec::new(), Vec::new());
    db.pending_chat_deletions = (0..300).map(|n| format!("chat-{n}")).collect();
    let state = state_from(&db, false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    assert_eq!(store.pending_chat_deletions().await.unwrap().len(), 300);
}

/// ts: generation-fenced secondary indexes serve cached reads via stat, return defensive clones, and reload on external edits or mode drift
#[tokio::test]
async fn generation_fenced_secondary_indexes_serve_cached_reads_via_stat_and_reload_on_drift() {
    let state = state_from(&empty_db(vec![], vec![]), true);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    assert_eq!(state.lock().unwrap().reads, 1);

    let mut run_a = sample_snapshot();
    run_a.updated_at = 20;
    let mut run_b = sample_snapshot();
    run_b.run_id = "run-2".to_owned();
    run_b.child_id = "child-2".to_owned();
    run_b.chat_id = "chat-2".to_owned();
    run_b.updated_at = 25;
    let manifest_b = SubagentPrivateRunManifestV2::v2_native(
        "run-2",
        "generation-1",
        "child-2",
        "chat-2",
        "workspace-1",
        "Review persistence",
        sample_authority("run-2", "chat-2", "grant-2", SubagentExecutionModeV2::Foreground),
    );
    store.upsert(run_a.clone(), sample_manifest()).await.unwrap();
    store.upsert(run_b.clone(), manifest_b).await.unwrap();
    store.prepare_effect(effect_input("tool-indexed")).await.unwrap();
    store.authorize_effect(effect_owner("tool-indexed")).await.unwrap();
    store.mark_effect_dispatch_started(effect_owner("tool-indexed")).await.unwrap();

    let mut bg_snap = sample_snapshot();
    bg_snap.run_id = "run-bg".to_owned();
    bg_snap.child_id = "child-bg".to_owned();
    bg_snap.updated_at = 15;
    let bg = sample_background_record(bg_snap);
    assert!(store.background_put(bg, None).await.unwrap());

    assert_eq!(state.lock().unwrap().reads, 1);
    let stats_before = state.lock().unwrap().stats;

    let mut got_a = store.get("run-1").await.unwrap().unwrap();
    let mut chat1_list = store.list_by_chat("chat-1").await.unwrap();
    let mut combined = store.get_with_effect_activity("run-1", "chat-1").await.unwrap().unwrap();
    let cross_chat = store.get_with_effect_activity("run-1", "chat-2").await.unwrap();
    let effect_by_id = store.get_effect(effect_owner("tool-indexed")).await.unwrap().unwrap();
    let chat_effects = store.list_effects_by_chat("chat-1").await.unwrap();
    let run_effects = store.list_effect_activity_for_run("run-1", "chat-1").await.unwrap();
    let mut bg_got = store.background_get("run-bg").await.unwrap().unwrap();
    let mut bg_list = store.background_list().await.unwrap();

    assert_eq!(state.lock().unwrap().reads, 1);
    assert_eq!(state.lock().unwrap().stats - stats_before, 9);
    assert_eq!(got_a, run_a);
    let ids: Vec<_> = chat1_list.iter().map(|e| e.run_id.as_str()).collect();
    assert_eq!(ids, vec!["run-1", "run-bg"]);
    assert_eq!(combined.0, run_a);
    assert_eq!(combined.1.len(), 1);
    assert_eq!(combined.1[0].state, "dispatch_started");
    assert!(cross_chat.is_none());
    assert_eq!(effect_by_id.state, DurableSubagentEffectStateV2::DispatchStarted);
    assert_eq!(chat_effects.len(), 1);
    assert_eq!(run_effects, combined.1);
    assert_eq!(bg_got.snapshot.run_id, "run-bg");
    assert_eq!(bg_list.len(), 1);

    // Mutating returned values never corrupts cached indexes.
    got_a.warnings.push("mutated-warning".to_owned());
    chat1_list[0].label = "mutated-label".to_owned();
    chat1_list.pop();
    combined.0.label = "mutated-combined".to_owned();
    combined.1[0].label = "mutated-effect".to_owned();
    bg_got.events.push(BackgroundSubagentEventV2 {
        sequence: 99,
        at: 99,
        kind: BackgroundSubagentEventKindV2::Transition,
        state: SubagentRunStateV2::Completed,
    });
    bg_list[0].snapshot.label = "mutated-bg".to_owned();
    assert_eq!(store.get("run-1").await.unwrap(), Some(run_a));
    assert_eq!(store.list_by_chat("chat-1").await.unwrap().len(), 2);
    assert_ne!(store.get_with_effect_activity("run-1", "chat-1").await.unwrap().unwrap().1[0].label, "mutated-effect");
    assert_eq!(store.background_get("run-bg").await.unwrap().unwrap().events.len(), 1);
    assert_eq!(state.lock().unwrap().reads, 1);

    // External generation advance triggers one reload.
    let mut durable = persisted_db(&state);
    durable.store_revision += 1;
    for entry in &mut durable.snapshots {
        if entry.run_id == "run-2" {
            entry.revision = 2;
            entry.label = "Externally updated".to_owned();
            entry.updated_at = 40;
        }
    }
    {
        let mut st = state.lock().unwrap();
        st.counter += 1;
        st.generation = format!("{:x}-1-1-1-1-1-1-1-1", st.counter);
        st.contents = Some(format!("{}\n", serde_json::to_string_pretty(&durable).unwrap()));
    }
    assert_eq!(store.get("run-2").await.unwrap().unwrap().label, "Externally updated");
    assert_eq!(state.lock().unwrap().reads, 2);
    assert_eq!(store.get("run-2").await.unwrap().unwrap().label, "Externally updated");
    assert_eq!(state.lock().unwrap().reads, 2);

    // Permissive mode drift reported by stat falls back to read() to repair and reload.
    state.lock().unwrap().invalid_mode_once = true;
    assert_eq!(store.get("run-2").await.unwrap().unwrap().label, "Externally updated");
    assert_eq!(state.lock().unwrap().reads, 3);
}

/// ts: storage doubles without stat fall back to generation-checked read calls
#[tokio::test]
async fn storage_doubles_without_stat_fall_back_to_generation_checked_read_calls() {
    let state = state_from(&empty_db(vec![sample_snapshot()], vec![sample_manifest()]), false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(20)), 512);
    store.initialize().await.unwrap();
    assert_eq!(state.lock().unwrap().reads, 1);
    assert_eq!(store.get("run-1").await.unwrap().unwrap().run_id, "run-1");
    assert_eq!(store.get_with_effect_activity("run-1", "chat-1").await.unwrap().unwrap().0.run_id, "run-1");
    assert_eq!(state.lock().unwrap().reads, 3);
}

/// ts: authority digest caches frozen authorities without colliding distinct grants
#[test]
fn authority_digest_caches_frozen_authorities_without_colliding_distinct_grants() {
    let first = sample_authority("run-1", "chat-1", "grant-1", SubagentExecutionModeV2::Foreground);
    let second = sample_authority("run-1", "chat-1", "grant-distinct", SubagentExecutionModeV2::Foreground);
    let digest1 = subagent_authority_digest_v2(&first);
    let digest2 = subagent_authority_digest_v2(&first);
    let digest_distinct = subagent_authority_digest_v2(&second);
    let uncached_clone = first.clone();
    assert_eq!(digest1, digest2);
    assert_eq!(subagent_authority_digest_v2(&uncached_clone), digest1);
    assert_ne!(digest1, digest_distinct);
}

/// rust-only: a restart interrupts a running workflow, keeps the time of its last real progress
/// (what the 24-hour automatic resume counts from), and drops every claim of the closed app
/// (`reconcileWorkflowRunAfterRestart`, workflow-reuse-core.ts:627-650)
#[tokio::test]
async fn a_restart_keeps_when_a_workflow_last_made_progress_and_drops_stale_claims() {
    let workflow = |id: &str, state: &str, claimed: bool| -> WorkflowRunRecordV2 {
        let mut record = serde_json::json!({
            "version": 2, "workflowId": id, "chatId": "chat-1", "workspaceId": "workspace-1",
            "state": state, "updatedAt": 20, "label": "Kept"
        });
        if claimed {
            record["activeClaim"] = serde_json::json!({
                "claimId": "claim-1", "ownerId": "closed-app", "claimedAt": 20, "expiresAt": 9_000_000_000_i64
            });
        }
        serde_json::from_value(record).unwrap()
    };
    let mut db = empty_db(vec![], vec![]);
    db.workflows = Some(vec![
        workflow("running", "running", true),
        workflow("partial", "partial", true),
        workflow("done", "completed", false),
    ]);
    let state = state_from(&db, false);
    let store = make_store(Arc::clone(&state), Arc::new(AtomicI64::new(1_000_000)), 512);
    store.initialize().await.unwrap();

    let running = store.get_workflow_run("running").await.unwrap().unwrap();
    assert_eq!((running.state.as_str(), running.updated_at), ("interrupted", 20));
    assert_eq!(running.extra.get("finishedAt"), Some(&serde_json::json!(1_000_000)));
    assert_eq!((running.active_claim.is_none(), running.extra.get("label")), (true, Some(&serde_json::json!("Kept"))));
    assert_eq!(store.get_workflow_run("partial").await.unwrap(), Some(workflow("partial", "partial", false)));
    assert_eq!(store.get_workflow_run("done").await.unwrap(), Some(workflow("done", "completed", false)));

    // Nothing is left to reconcile, so the next start writes nothing.
    let writes = state.lock().unwrap().writes;
    make_store(Arc::clone(&state), Arc::new(AtomicI64::new(2_000_000)), 512).initialize().await.unwrap();
    assert_eq!(state.lock().unwrap().writes, writes);
}
