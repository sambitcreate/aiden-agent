//! port-of: main/services/subagents/subagent-run-store-core.test.ts

use std::collections::HashSet;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::control_ipc::RendererDocumentOwner;
use aiden_subagents::event_projector::{
    FinishSubagentRunInput, RegisterSubagentRunInput, SubagentEventProjector, SubagentEventProjectorOptions,
};
use aiden_subagents::history_read::{
    BoxHistoryFut, HistoryChatMessage, HistoryChatMessageSubagents, HistoryChatRecord, SubagentHistoryReadDeps,
    read_subagent_history_for_owner,
};
use aiden_subagents::run_store_core::{
    MAX_SUBAGENT_CHAT_TOMBSTONES, SubagentRunStoreV1, SubagentRunStoreV1Options,
    parse_subagent_run_database_v1_for_migration, reconcile_pending_chat_deletions,
};
use aiden_subagents::run_store_io::{
    BoxStorageFuture, MAX_SUBAGENT_RUN_STORE_BYTES, NativeRunStoreHooks, SubagentRunStoreReadResult,
    SubagentRunStoreStorage, SubagentRunStoreStorageError,
};
use aiden_subagents::wire::{
    SubagentMilestoneKind, SubagentProjectionNoticeKind, SubagentRole, SubagentRunSnapshot, SubagentRunSnapshotV1,
    SubagentRunState, parse_subagent_run_snapshot_v1, project_subagent_run_snapshot_to_v1,
};
use base64::Engine as _;
use serde_json::json;
use tokio::sync::Notify;

fn sample_snapshot() -> SubagentRunSnapshotV1 {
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
        label: "Review persistence".to_owned(),
        task_preview: "Inspect the private run store.".to_owned(),
        state: SubagentRunState::Completed,
        started_at: 10,
        updated_at: 20,
        finished_at: Some(20),
        model_id: "test-model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 2,
        tools: 3,
        tokens: 40,
        activity: None,
        latest_text: None,
        milestones: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        projection_notices: None,
    }
}

fn framed_irregular_encoding(value: &str) -> String {
    let widths = [4usize, 7, 5, 9];
    let mut chunks = Vec::new();
    let mut offset = 0usize;
    let mut w_idx = 0usize;
    while offset < value.len() {
        let w = widths[w_idx % widths.len()];
        let end = (offset + w).min(value.len());
        chunks.push(&value[offset..end]);
        offset = end;
        w_idx += 1;
    }
    format!("ALPHA BRAVO CIVIC DELTA HOTEL {} INDIA JULIET KILO MANGO NOVEL", chunks.join(" \t"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NextWriteFailure {
    BeforeInstall,
    AfterInstall,
}

pub(crate) struct MemoryState {
    contents: Option<Vec<u8>>,
    generation: String,
    counter: u64,
    next_write_failure: Option<NextWriteFailure>,
    read_failures: usize,
    read_count: usize,
    pause_first_read: Option<(Arc<Notify>, Arc<Notify>)>,
    first_read_paused: bool,
}

impl MemoryState {
    pub(crate) fn from_str(contents: &str) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            contents: Some(contents.as_bytes().to_vec()),
            generation: "1-1-1-1-1-1-1-1-1".to_owned(),
            counter: 1,
            next_write_failure: None,
            read_failures: 0,
            read_count: 0,
            pause_first_read: None,
            first_read_paused: false,
        }))
    }

    fn empty() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            contents: None,
            generation: "missing".to_owned(),
            counter: 0,
            next_write_failure: None,
            read_failures: 0,
            read_count: 0,
            pause_first_read: None,
            first_read_paused: false,
        }))
    }
}

struct ControlledStorage {
    state: Arc<Mutex<MemoryState>>,
}

impl SubagentRunStoreStorage for ControlledStorage {
    fn cleanup(&self) -> BoxStorageFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }

    fn read(&self) -> BoxStorageFuture<'_, SubagentRunStoreReadResult> {
        Box::pin(async {
            let pause = {
                let mut g = self.state.lock().unwrap();
                g.read_count += 1;
                if g.read_failures > 0 {
                    g.read_failures -= 1;
                    return Err(SubagentRunStoreStorageError::io("simulated durable read failure"));
                }
                if !g.first_read_paused {
                    g.first_read_paused = true;
                    g.pause_first_read.clone()
                } else {
                    None
                }
            };
            if let Some((started, release)) = pause {
                started.notify_waiters();
                release.notified().await;
            }
            let g = self.state.lock().unwrap();
            match &g.contents {
                None => {
                    if g.generation == "missing" {
                        Ok(SubagentRunStoreReadResult::Missing)
                    } else {
                        Ok(SubagentRunStoreReadResult::Oversized { generation: g.generation.clone() })
                    }
                }
                Some(bytes) => {
                    Ok(SubagentRunStoreReadResult::Data { contents: bytes.clone(), generation: g.generation.clone() })
                }
            }
        })
    }

    fn write<'a>(&'a self, expected: &'a str, contents: &'a str) -> BoxStorageFuture<'a, String> {
        Box::pin(async move {
            let mut g = self.state.lock().unwrap();
            if expected != g.generation {
                return Err(SubagentRunStoreStorageError::io("simulated destination generation change"));
            }
            let failure = g.next_write_failure.take();
            if failure == Some(NextWriteFailure::BeforeInstall) {
                return Err(SubagentRunStoreStorageError::io("simulated pre-install write failure"));
            }
            g.counter += 1;
            g.contents = Some(contents.as_bytes().to_vec());
            g.generation = format!("{:x}-1-1-1-1-1-1-1-1", g.counter);
            if failure == Some(NextWriteFailure::AfterInstall) {
                return Err(SubagentRunStoreStorageError::io("simulated post-install acknowledgement failure"));
            }
            Ok(g.generation.clone())
        })
    }

    fn sync_directory(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn close(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

pub(crate) fn controlled_store(state: Arc<Mutex<MemoryState>>) -> SubagentRunStoreV1 {
    SubagentRunStoreV1::new(
        PathBuf::from("/private/subagent-runs"),
        SubagentRunStoreV1Options {
            storage_factory: Some(Arc::new(move |_| Arc::new(ControlledStorage { state: state.clone() }))),
            ..Default::default()
        },
    )
}

async fn read_history_from_store(
    store: &SubagentRunStoreV1,
    chat_id: &str,
    run_id: &str,
) -> Result<Option<SubagentRunSnapshotV1>, String> {
    struct Owner;
    impl RendererDocumentOwner for Owner {
        fn document_id(&self) -> &str {
            "1:1:run-store-history"
        }
        fn is_destroyed(&self) -> bool {
            false
        }
        fn on_invalidated(&self, _cb: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
            Box::new(|| {})
        }
    }
    struct Deps<'s> {
        store: &'s SubagentRunStoreV1,
        chat_id: String,
        run_id: String,
    }
    impl SubagentHistoryReadDeps for Deps<'_> {
        fn get_chat<'a>(&'a self, _chat_id: &'a str) -> BoxHistoryFut<'a, Option<HistoryChatRecord>> {
            let cid = self.chat_id.clone();
            let rid = self.run_id.clone();
            Box::pin(async move {
                Ok(Some(HistoryChatRecord {
                    id: cid,
                    workspace_id: Some("workspace-1".to_owned()),
                    messages: vec![HistoryChatMessage {
                        role: "assistant".to_owned(),
                        subagents: Some(HistoryChatMessageSubagents {
                            generation_id: "generation-1".to_owned(),
                            run_ids: vec![rid],
                        }),
                    }],
                }))
            })
        }
        fn get_snapshot<'a>(&'a self, run_id: &'a str) -> BoxHistoryFut<'a, Option<SubagentRunSnapshot>> {
            let rid = run_id.to_owned();
            Box::pin(async move {
                let got = self.store.get(&rid).await.map_err(|e| e.0)?;
                Ok(got.map(|s| SubagentRunSnapshot::V1(Box::new(s))))
            })
        }
    }
    let deps = Deps { store, chat_id: chat_id.to_owned(), run_id: run_id.to_owned() };
    let res = read_subagent_history_for_owner(&Owner, chat_id, run_id, &deps).await?;
    Ok(res.map(|s| match s {
        SubagentRunSnapshot::V1(v1) => *v1,
        SubagentRunSnapshot::V2(v2) => project_subagent_run_snapshot_to_v1(&v2),
    }))
}

async fn assert_unreadable_deletion_evidence_blocks_restart<F>(corrupt: F)
where
    F: FnOnce(&[u8]) -> Vec<u8>,
{
    let tmp = tempfile::tempdir().unwrap();
    let runs_dir = tmp.path().join("runs");
    let before = SubagentRunStoreV1::new(&runs_dir, SubagentRunStoreV1Options::default());
    let mut del_run = sample_snapshot();
    del_run.chat_id = "chat-deleted-restart".to_owned();
    before.upsert(del_run).await.unwrap();
    let mut surviving = sample_snapshot();
    surviving.run_id = "run-surviving-evidence".to_owned();
    surviving.child_id = "child-surviving-evidence".to_owned();
    surviving.chat_id = "chat-surviving-evidence".to_owned();
    before.upsert(surviving.clone()).await.unwrap();
    before.delete_chat("chat-deleted-restart").await.unwrap();
    before.close().await.unwrap();

    let target = runs_dir.join("runs.json");
    let repairable = std::fs::read(&target).unwrap();
    let unreadable = corrupt(&repairable);
    std::fs::write(&target, &unreadable).unwrap();

    let restarted = SubagentRunStoreV1::new(&runs_dir, SubagentRunStoreV1Options::default());
    assert!(restarted.initialize().await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert!(restarted.pending_chat_deletions().await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert!(restarted.get(&surviving.run_id).await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert!(
        restarted
            .list_by_chat(&surviving.chat_id)
            .await
            .unwrap_err()
            .0
            .contains("unreadable evidence and was preserved")
    );
    let mut blocked = sample_snapshot();
    blocked.run_id = "run-blocked-by-unreadable-evidence".to_owned();
    blocked.child_id = "child-blocked-by-unreadable-evidence".to_owned();
    blocked.chat_id = "chat-blocked-by-unreadable-evidence".to_owned();
    assert!(restarted.upsert(blocked).await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert!(
        restarted
            .delete_chat("chat-blocked-by-unreadable-evidence")
            .await
            .unwrap_err()
            .0
            .contains("unreadable evidence and was preserved")
    );
    assert!(
        restarted
            .complete_chat_deletion("chat-deleted-restart")
            .await
            .unwrap_err()
            .0
            .contains("unreadable evidence and was preserved")
    );
    assert_eq!(std::fs::read(&target).unwrap(), unreadable);

    // Explicit external repair allows recovery.
    std::fs::write(&target, &repairable).unwrap();
    restarted.initialize().await.unwrap();
    let mut removed = Vec::new();
    let reconciled = reconcile_pending_chat_deletions(&restarted, |cid| {
        removed.push(cid);
        async { Ok(()) }
    })
    .await
    .unwrap();
    assert_eq!(reconciled, vec!["chat-deleted-restart".to_owned()]);
    assert!(restarted.pending_chat_deletions().await.unwrap().is_empty());
    assert_eq!(restarted.get(&surviving.run_id).await.unwrap(), Some(surviving));
    restarted.close().await.unwrap();
}

// 1
/// ts: lossless V1 migration accepts only exact non-normalizing evidence
#[test]
fn lossless_v1_migration_accepts_only_exact_non_normalizing_evidence() {
    let run = sample_snapshot();
    let current = json!({ "version": 1, "runs": [run], "pendingChatDeletions": [] });
    let parsed = parse_subagent_run_database_v1_for_migration(&current.to_string()).unwrap();
    assert_eq!(parsed.runs.len(), 1);
    assert!(parsed.pending_chat_deletions.is_empty());

    let legacy = json!({ "version": 1, "runs": [run] });
    let parsed_legacy = parse_subagent_run_database_v1_for_migration(&legacy.to_string()).unwrap();
    assert_eq!(parsed_legacy.runs, parsed.runs);

    let mut extra = serde_json::to_value(&run).unwrap();
    extra.as_object_mut().unwrap().insert("unknown".to_owned(), json!(true));
    assert!(
        parse_subagent_run_database_v1_for_migration(
            &json!({ "version": 1, "runs": [extra], "pendingChatDeletions": [] }).to_string()
        )
        .is_err()
    );

    let dup_err = parse_subagent_run_database_v1_for_migration(
        &json!({ "version": 1, "runs": [run, run], "pendingChatDeletions": [] }).to_string(),
    )
    .unwrap_err();
    assert!(dup_err.0.contains("duplicate runs"));

    let del_err = parse_subagent_run_database_v1_for_migration(
        &json!({ "version": 1, "runs": [run], "pendingChatDeletions": ["chat-1"] }).to_string(),
    )
    .unwrap_err();
    assert!(del_err.0.contains("deletion-owned"));

    assert!(
        parse_subagent_run_database_v1_for_migration(
            r#"{"version":1,"version":1,"runs":[],"pendingChatDeletions":[]}"#
        )
        .is_err()
    );
}

// 2
/// ts: only the exact legacy v1 root shape migrates to the current schema
#[tokio::test]
async fn only_exact_legacy_v1_root_shape_migrates_to_current_schema() {
    let legacy = format!("{}\n", json!({ "version": 1, "runs": [sample_snapshot()] }));
    let state = MemoryState::from_str(&legacy);
    let store = controlled_store(state.clone());
    store.initialize().await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), Some(sample_snapshot()));
    let g = state.lock().unwrap();
    let persisted: serde_json::Value = serde_json::from_slice(g.contents.as_ref().unwrap()).unwrap();
    assert_eq!(persisted["version"], json!(1));
    assert_eq!(persisted["pendingChatDeletions"], json!([]));
    assert_eq!(g.counter, 2);
}

// 3
/// ts: BOM, zero-width, and unknown root-key mutations remain byte-identical evidence
#[tokio::test]
async fn bom_zero_width_and_unknown_root_key_mutations_remain_byte_identical() {
    let valid = json!({ "version": 1, "runs": [sample_snapshot()], "pendingChatDeletions": ["chat-1"] }).to_string();
    let cases = [
        format!("\u{feff}{valid}\n"),
        format!("{}\n", valid.replace("pendingChatDeletions", "pendingChatDeletions\u{200b}")),
        format!("{},\"unexpected\":[]}}\n", &valid[..valid.len() - 1]),
    ];
    for c in cases {
        let state = MemoryState::from_str(&c);
        let store = controlled_store(state.clone());
        assert!(store.initialize().await.unwrap_err().0.contains("unreadable evidence and was preserved"));
        assert!(store.pending_chat_deletions().await.unwrap_err().0.contains("unreadable evidence and was preserved"));
        let g = state.lock().unwrap();
        assert_eq!(g.contents.as_deref(), Some(c.as_bytes()));
        assert_eq!(g.counter, 1);
    }
}

// 4
/// ts: escaped exact keys and same-named nested keys do not confuse root schema validation
#[tokio::test]
async fn escaped_exact_keys_and_same_named_nested_keys_do_not_confuse_root_validation() {
    let valid = serde_json::to_string(&sample_snapshot()).unwrap();
    let contents = format!(
        r#"{{"version":1,"runs":[{valid},{{"pendingChatDeletions":["nested-not-authority"]}}],"pendingChatDeleti\u006fns":[]}}"#
    );
    let state = MemoryState::from_str(&contents);
    let store = controlled_store(state.clone());
    store.initialize().await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), Some(sample_snapshot()));
    let g = state.lock().unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(g.contents.as_ref().unwrap()).unwrap();
    assert_eq!(parsed["pendingChatDeletions"], json!([]));
    assert_eq!(parsed["runs"].as_array().unwrap().len(), 1);
}

// 5
/// ts: strict decoding preserves valid Unicode run history
#[tokio::test]
async fn strict_decoding_preserves_valid_unicode_run_history() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let mut unicode = sample_snapshot();
    unicode.label = "Review café and 日本語".to_owned();
    unicode.task_preview = "Inspect the résumé 🧪.".to_owned();
    unicode.terminal_markdown = Some("Completed safely — naïve input preserved.".to_owned());
    let writer = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    writer.upsert(unicode.clone()).await.unwrap();
    writer.close().await.unwrap();

    let restarted = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    restarted.initialize().await.unwrap();
    assert_eq!(restarted.get(&unicode.run_id).await.unwrap(), Some(unicode));
    let raw = std::fs::read_to_string(dir.join("runs.json")).unwrap();
    assert!(raw.contains("café and 日本語"));
    assert!(raw.contains("résumé 🧪"));
    restarted.close().await.unwrap();
}

// 6
/// ts: persists renderer-safe snapshots atomically with private modes
#[tokio::test]
async fn persists_renderer_safe_snapshots_atomically_with_private_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    store.upsert(sample_snapshot()).await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), Some(sample_snapshot()));
    assert_eq!(store.list_by_chat("chat-1").await.unwrap(), vec![sample_snapshot()]);
    assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(dir.join("runs.json")).unwrap().permissions().mode() & 0o777, 0o600);
    let tmps: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(tmps.is_empty());
    store.close().await.unwrap();
}

// 7
/// ts: persists and replays only bounded renderer-safe milestone kinds
#[tokio::test]
async fn persists_and_replays_only_bounded_renderer_safe_milestone_kinds() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let mut with_m = sample_snapshot();
    with_m.milestones = Some(vec![
        SubagentMilestoneKind::Reading,
        SubagentMilestoneKind::Listing,
        SubagentMilestoneKind::Searching,
        SubagentMilestoneKind::Composing,
    ]);
    store.upsert(with_m.clone()).await.unwrap();
    let restarted = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    assert_eq!(restarted.get("run-1").await.unwrap(), Some(with_m));
    let raw = std::fs::read_to_string(dir.join("runs.json")).unwrap();
    for bad in ["read_file", "list_dir", "grep", "/Users/"] {
        assert!(!raw.contains(bad));
    }
    store.close().await.unwrap();
    restarted.close().await.unwrap();
}

// 8
/// ts: persists already-redacted projector fields without reinterpreting JSON syntax
#[tokio::test]
async fn persists_already_redacted_projector_fields_without_reinterpreting_json_syntax() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let proj = SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-redacted".to_owned(),
        chat_id: "chat-redacted".to_owned(),
        workspace_id: "workspace-redacted".to_owned(),
        persist: None,
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 100)),
    });
    proj.register(RegisterSubagentRunInput {
        run_id: "run-redacted".to_owned(),
        group_id: "generation-redacted:group-1".to_owned(),
        generation_id: "generation-redacted".to_owned(),
        child_id: "child-redacted".to_owned(),
        chat_id: "chat-redacted".to_owned(),
        workspace_id: "workspace-redacted".to_owned(),
        role: SubagentRole::Reviewer,
        label: "Check NODE_ENV\u{200b}＝production".to_owned(),
        task: "Inspect ／Users/alice/private.".to_owned(),
        model_id: "model-redacted".to_owned(),
        model_selection_source: None,
        context_window: None,
    })
    .unwrap();
    let projected = proj.snapshots()[0].clone();
    store.upsert(projected.clone()).await.unwrap();
    let persisted = store.get("run-redacted").await.unwrap().unwrap();
    assert_eq!(persisted, projected);
    assert!(persisted.label.contains("[REDACTED") || !persisted.label.contains("production"));
    assert!(persisted.task_preview.contains("[REDACTED") || !persisted.task_preview.contains("/Users/alice"));
}

// 9
/// ts: projection provenance cannot disappear or change before terminal evidence
#[tokio::test]
async fn projection_provenance_cannot_disappear_or_change_before_terminal_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let mut running = sample_snapshot();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    running.projection_notices = Some(vec![SubagentProjectionNoticeKind::TaskTruncated]);
    store.upsert(running.clone()).await.unwrap();

    let mut dropped = running.clone();
    dropped.revision = 2;
    dropped.updated_at = 21;
    dropped.projection_notices = None;
    assert!(store.upsert(dropped).await.unwrap_err().0.contains("lifecycle cannot move backward"));

    let mut mutated = running.clone();
    mutated.revision = 2;
    mutated.updated_at = 21;
    mutated.projection_notices =
        Some(vec![SubagentProjectionNoticeKind::TaskTruncated, SubagentProjectionNoticeKind::DisplayFiltered]);
    assert!(store.upsert(mutated).await.unwrap_err().0.contains("lifecycle cannot move backward"));

    let mut terminal = running;
    terminal.revision = 2;
    terminal.state = SubagentRunState::Completed;
    terminal.updated_at = 22;
    terminal.finished_at = Some(22);
    terminal.terminal_markdown = Some("Done.\n\n... [report truncated]".to_owned());
    terminal.projection_notices = Some(vec![
        SubagentProjectionNoticeKind::TaskTruncated,
        SubagentProjectionNoticeKind::ReportTruncated,
        SubagentProjectionNoticeKind::DisplayFiltered,
    ]);
    store.upsert(terminal.clone()).await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap().unwrap().projection_notices, terminal.projection_notices);
}

// 10
/// ts: repairs permissive modes on an existing private store
#[tokio::test]
async fn repairs_permissive_modes_on_existing_private_store() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("runs.json");
    std::fs::write(&target, json!({ "version": 1, "runs": [sample_snapshot()] }).to_string()).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    let retained = std::fs::File::open(&target).unwrap();
    let orig_ino = retained.metadata().unwrap().ino();

    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    assert_eq!(store.list_by_chat("chat-1").await.unwrap().len(), 1);
    let installed = std::fs::metadata(&target).unwrap();
    assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(installed.permissions().mode() & 0o777, 0o600);
    assert_ne!(installed.ino(), orig_ino);
    let retained_identity = retained.metadata().unwrap();
    assert_eq!(retained_identity.ino(), orig_ino);
    assert_eq!(retained_identity.permissions().mode() & 0o777, 0o644);
    assert_eq!(retained_identity.nlink(), 0);
}

// 11
/// ts: rejects credentials and absolute paths before writing
#[tokio::test]
async fn rejects_credentials_and_absolute_paths_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let mut bad1 = sample_snapshot();
    bad1.task_preview = "Read /Users/person/private.txt with OPENAI_API_KEY=top-secret-value".to_owned();
    assert!(store.upsert(bad1).await.unwrap_err().0.contains("Invalid subagent run snapshot"));

    let mut bad2 = sample_snapshot();
    bad2.terminal_markdown = Some("Found Bearer abcdefghijklmnop in C:\\Users\\person\\secret.txt".to_owned());
    assert!(store.upsert(bad2).await.unwrap_err().0.contains("Invalid subagent run snapshot"));
    assert!(!dir.join("runs.json").exists());
}

// 12
/// ts: rejects framed encodings on write and removes them from durable replay
#[tokio::test]
async fn rejects_framed_encodings_on_write_and_removes_from_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("OPENAI_API_KEY=correct-horse-framed-store");
    let unsafe_md = framed_irregular_encoding(&b64);

    let mut bad = sample_snapshot();
    bad.terminal_markdown = Some(unsafe_md.clone());
    assert!(store.upsert(bad).await.unwrap_err().0.contains("Invalid subagent run snapshot"));

    std::fs::create_dir_all(&dir).unwrap();
    let mut valid = sample_snapshot();
    valid.run_id = "run-valid-framed".to_owned();
    valid.child_id = "child-valid-framed".to_owned();
    let mut unsafe_snap = sample_snapshot();
    unsafe_snap.run_id = "run-unsafe-framed".to_owned();
    unsafe_snap.child_id = "child-unsafe-framed".to_owned();
    unsafe_snap.terminal_markdown = Some(unsafe_md);
    std::fs::write(
        dir.join("runs.json"),
        json!({ "version": 1, "runs": [valid, unsafe_snap], "pendingChatDeletions": [] }).to_string(),
    )
    .unwrap();

    let replayed = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let ids: Vec<_> = replayed.list_by_chat("chat-1").await.unwrap().into_iter().map(|r| r.run_id).collect();
    assert_eq!(ids, vec!["run-valid-framed"]);
    assert!(!std::fs::read_to_string(dir.join("runs.json")).unwrap().contains("ALPHA"));
}

// 13
/// ts: rejects private identifiers on write and scrubs them during durable replay
#[tokio::test]
async fn rejects_private_identifiers_on_write_and_scrubs_during_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let b64_path = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode("/Users/alice/private.txt")
        .as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join(".");
    let hex_key = "OPENAI_API_KEY=correct-horse-battery-staple"
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        .as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join(".");
    let secrets = vec![
        "sk-abcdefghijklmno".to_owned(),
        "c2stYWJjZGVmZ2hpamtsbW5v".to_owned(),
        "ONVS2YLCMNSGKZTHNBUWU23MNVXG6".to_owned(),
        "run-c2stYWJjZGVmZ2hpamtsbW5v-suffix".to_owned(),
        "c2st.YWJj.ZGVm.Z2hp.amts.bW5v".to_owned(),
        b64_path,
        hex_key,
    ];
    for secret in &secrets {
        for field in 0..6 {
            let mut s = sample_snapshot();
            match field {
                0 => s.run_id = secret.clone(),
                1 => s.group_id = secret.clone(),
                2 => s.generation_id = secret.clone(),
                3 => s.child_id = secret.clone(),
                4 => s.chat_id = secret.clone(),
                _ => s.workspace_id = secret.clone(),
            }
            assert!(store.upsert(s).await.is_err(), "accepted secret {secret} in field {field}");
        }
    }
    assert!(!dir.join("runs.json").exists());

    std::fs::create_dir_all(&dir).unwrap();
    let mut valid = sample_snapshot();
    valid.run_id = "run-valid".to_owned();
    valid.child_id = "child-valid".to_owned();
    let mut all = vec![serde_json::to_value(&valid).unwrap()];
    for (si, secret) in secrets.iter().enumerate() {
        let mut bad = valid.clone();
        bad.run_id = format!("run-unsafe-{si}");
        bad.child_id = secret.clone();
        all.push(serde_json::to_value(&bad).unwrap());
    }
    std::fs::write(dir.join("runs.json"), json!({ "version": 1, "runs": all, "pendingChatDeletions": [] }).to_string())
        .unwrap();
    let replayed = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let ids: Vec<_> = replayed.list_by_chat("chat-1").await.unwrap().into_iter().map(|r| r.run_id).collect();
    assert_eq!(ids, vec!["run-valid"]);
    let raw = std::fs::read_to_string(dir.join("runs.json")).unwrap();
    for secret in &secrets {
        assert!(!raw.contains(secret));
    }
}

// 14
/// ts: projector, parser, and durable replay never retain POSIX environment values
#[tokio::test]
async fn projector_parser_and_durable_replay_never_retain_posix_env_values() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let task_val = "task-export-lowercase-environment-value,semicolon;brace}";
    let env_val = "terminal-env-lowercase-environment-value,semicolon;brace}";
    let bare_val = "terminal-bare-mixed-case-environment-value,semicolon;brace}";
    let declare_val = "terminal-declare-lowercase-environment-value,semicolon;brace}";
    let proj = SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-environment-boundary".to_owned(),
        chat_id: "chat-environment-boundary".to_owned(),
        workspace_id: "workspace-environment-boundary".to_owned(),
        persist: None,
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 100)),
    });
    proj.register(RegisterSubagentRunInput {
        run_id: "run-environment-boundary".to_owned(),
        group_id: "generation-environment-boundary:group-1".to_owned(),
        generation_id: "generation-environment-boundary".to_owned(),
        child_id: "child-environment-boundary".to_owned(),
        chat_id: "chat-environment-boundary".to_owned(),
        workspace_id: "workspace-environment-boundary".to_owned(),
        role: SubagentRole::Reviewer,
        label: "Review environment persistence".to_owned(),
        task: format!("Inspect export foo={task_val}"),
        model_id: "model-environment-boundary".to_owned(),
        model_selection_source: None,
        context_window: None,
    })
    .unwrap();
    proj.finish(FinishSubagentRunInput {
        run_id: "run-environment-boundary".to_owned(),
        state: SubagentRunState::Completed,
        report: Some(format!("env foo={env_val} command\nmixedName={bare_val} command\ndeclare -x foo={declare_val}")),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let projected = proj.snapshots()[0].clone();
    let projected_value = serde_json::to_value(&projected).unwrap();
    assert!(parse_subagent_run_snapshot_v1(&projected_value).is_some());
    let mut with_task = projected_value.clone();
    with_task["taskPreview"] = json!(format!("export foo={task_val}"));
    assert!(parse_subagent_run_snapshot_v1(&with_task).is_none());
    let mut with_terminal = projected_value.clone();
    with_terminal["latestText"] = json!(format!("env foo={env_val} command"));
    with_terminal["terminalMarkdown"] = json!(format!("mixedName={bare_val} command\ndeclare -x foo={declare_val}"));
    assert!(parse_subagent_run_snapshot_v1(&with_terminal).is_none());
    store.upsert(projected.clone()).await.unwrap();
    store.close().await.unwrap();
    let durable = std::fs::read_to_string(dir.join("runs.json")).unwrap();
    for secret in [
        "task-export-lowercase-environment-value",
        "terminal-env-lowercase-environment-value",
        "terminal-bare-mixed-case-environment-value",
        "terminal-declare-lowercase-environment-value",
    ] {
        assert!(!durable.contains(secret), "leaked {secret}");
    }
    let replayed_store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let replayed = replayed_store.get("run-environment-boundary").await.unwrap();
    assert_eq!(replayed, Some(projected));
    assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(replayed.unwrap()).unwrap()).is_some());
    replayed_store.close().await.unwrap();
}

// 15
/// ts: durable replay never restores JSON named-control credentials
#[tokio::test]
async fn durable_replay_never_restores_json_named_control_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let proj = SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-named-control".to_owned(),
        chat_id: "chat-named-control".to_owned(),
        workspace_id: "workspace-named-control".to_owned(),
        persist: None,
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 100)),
    });
    proj.register(RegisterSubagentRunInput {
        run_id: "run-named-control".to_owned(),
        group_id: "generation-named-control:group-1".to_owned(),
        generation_id: "generation-named-control".to_owned(),
        child_id: "child-named-control".to_owned(),
        chat_id: "chat-named-control".to_owned(),
        workspace_id: "workspace-named-control".to_owned(),
        role: SubagentRole::Reviewer,
        label: "Check escaped output".to_owned(),
        task: r"Inspect api\tkey=correct-horse-battery-staple.".to_owned(),
        model_id: "model-named-control".to_owned(),
        model_selection_source: None,
        context_window: None,
    })
    .unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(r"api\rkey=correct-horse-battery-staple");
    proj.finish(FinishSubagentRunInput {
        run_id: "run-named-control".to_owned(),
        state: SubagentRunState::Completed,
        report: Some(b64),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    store.upsert(proj.snapshots()[0].clone()).await.unwrap();
    let replayed = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let got = replayed.get("run-named-control").await.unwrap().unwrap();
    assert!(got.task_preview.contains("REDACTED"));
    assert!(got.terminal_markdown.as_deref().unwrap_or("").contains("REDACTED"));
    let raw = std::fs::read_to_string(dir.join("runs.json")).unwrap();
    assert!(!raw.contains("correct-horse-battery-staple"));
}

// 16
/// ts: an unmatched angle cannot frame a lowercase shell assignment through projector, parser, or replay
#[tokio::test]
async fn unmatched_angle_cannot_frame_lowercase_shell_assignment() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let shell_program = r#"sh -c 'printf "<"; foo=supersecretvalue env'"#;
    let proj = SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-unmatched-angle".to_owned(),
        chat_id: "chat-unmatched-angle".to_owned(),
        workspace_id: "workspace-unmatched-angle".to_owned(),
        persist: None,
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 100)),
    });
    proj.register(RegisterSubagentRunInput {
        run_id: "run-unmatched-angle".to_owned(),
        group_id: "generation-unmatched-angle:group-1".to_owned(),
        generation_id: "generation-unmatched-angle".to_owned(),
        child_id: "child-unmatched-angle".to_owned(),
        chat_id: "chat-unmatched-angle".to_owned(),
        workspace_id: "workspace-unmatched-angle".to_owned(),
        role: SubagentRole::Reviewer,
        label: "Check an unmatched angle".to_owned(),
        task: shell_program.to_owned(),
        model_id: "model-unmatched-angle".to_owned(),
        model_selection_source: None,
        context_window: None,
    })
    .unwrap();
    proj.finish(FinishSubagentRunInput {
        run_id: "run-unmatched-angle".to_owned(),
        state: SubagentRunState::Completed,
        report: Some(shell_program.to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let projected = proj.snapshots()[0].clone();
    assert!(projected.task_preview.contains("REDACTED"));
    assert!(!projected.task_preview.contains("supersecretvalue"));
    assert!(projected.terminal_markdown.as_deref().unwrap_or("").contains("REDACTED"));
    assert!(!projected.terminal_markdown.as_deref().unwrap_or("").contains("supersecretvalue"));
    let mut bad_val = serde_json::to_value(&projected).unwrap();
    bad_val["taskPreview"] = json!(shell_program);
    assert!(parse_subagent_run_snapshot_v1(&bad_val).is_none());

    store.upsert(projected.clone()).await.unwrap();
    store.close().await.unwrap();
    assert!(!std::fs::read_to_string(dir.join("runs.json")).unwrap().contains("supersecretvalue"));
    let replayed = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    assert_eq!(replayed.get("run-unmatched-angle").await.unwrap(), Some(projected));
    replayed.close().await.unwrap();
}

// 17
/// ts: drops malformed and unsafe records loaded from disk
#[tokio::test]
async fn drops_malformed_and_unsafe_records_loaded_from_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir_all(&dir).unwrap();
    let mut valid = sample_snapshot();
    valid.run_id = "run-valid".to_owned();
    valid.child_id = "child-valid".to_owned();
    let mut bad_path = serde_json::to_value(&valid).unwrap();
    bad_path["runId"] = json!("/private/run");
    bad_path["childId"] = json!("child-path");
    let mut extra = serde_json::to_value(&valid).unwrap();
    extra["runId"] = json!("run-extra");
    extra["childId"] = json!("child-extra");
    extra["rawToolArguments"] = json!("secret");
    let mut entity = serde_json::to_value(&valid).unwrap();
    entity["runId"] = json!("run-entity-secret");
    entity["childId"] = json!("child-entity-secret");
    entity["terminalMarkdown"] = json!("api&#95;key=fake-super-secret-value");
    let mut named_ctrl = serde_json::to_value(&valid).unwrap();
    named_ctrl["runId"] = json!("run-named-control-secret");
    named_ctrl["childId"] = json!("child-named-control-secret");
    named_ctrl["terminalMarkdown"] = json!(r"api\nkey=correct-horse-battery-staple");

    std::fs::write(
        dir.join("runs.json"),
        json!({ "version": 1, "runs": [valid, bad_path, extra, entity, named_ctrl] }).to_string(),
    )
    .unwrap();
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let ids: Vec<_> = store.list_by_chat("chat-1").await.unwrap().into_iter().map(|r| r.run_id).collect();
    assert_eq!(ids, vec!["run-valid"]);
    let persisted = std::fs::read_to_string(dir.join("runs.json")).unwrap();
    for bad in ["fake-super-secret-value", "correct-horse-battery-staple", "&#95;"] {
        assert!(!persisted.contains(bad));
    }
}

// 18
/// ts: durable replay scrubs every claimant for a run ID with conflicting owners
#[tokio::test]
async fn durable_replay_scrubs_every_claimant_for_run_id_with_conflicting_owners() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir_all(&dir).unwrap();
    let original = sample_snapshot();
    let mut reassigned = sample_snapshot();
    reassigned.revision = 2;
    reassigned.chat_id = "chat-2".to_owned();
    reassigned.workspace_id = "workspace-2".to_owned();
    reassigned.updated_at = 30;
    reassigned.finished_at = Some(30);
    std::fs::write(
        dir.join("runs.json"),
        json!({ "version": 1, "runs": [original, reassigned], "pendingChatDeletions": [] }).to_string(),
    )
    .unwrap();
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    store.initialize().await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), None);
    assert!(store.list_by_chat("chat-1").await.unwrap().is_empty());
    assert!(store.list_by_chat("chat-2").await.unwrap().is_empty());
    let persisted: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("runs.json")).unwrap()).unwrap();
    assert_eq!(persisted["runs"], json!([]));
}

// 19
/// ts: V1 run store caches secondary indexes across stat checks, returns defensive clones, and reloads on external replacement or mode drift
#[tokio::test]
async fn v1_run_store_caches_indexes_returns_clones_and_reloads_on_external_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let first = sample_snapshot();
    let mut second = sample_snapshot();
    second.run_id = "run-2".to_owned();
    second.child_id = "child-2".to_owned();
    second.chat_id = "chat-2".to_owned();
    second.updated_at = 30;
    second.finished_at = Some(30);
    store.upsert(first.clone()).await.unwrap();
    store.upsert(second.clone()).await.unwrap();

    let mut got = store.get("run-1").await.unwrap().unwrap();
    let mut listed = store.list_by_chat("chat-1").await.unwrap();
    let detail = store.get_with_effect_activity("run-1", "chat-1").await.unwrap();
    assert_eq!(got, first);
    assert_eq!(listed, vec![first.clone()]);
    assert_eq!(detail, Some((first.clone(), Vec::new())));
    assert_eq!(store.get_with_effect_activity("run-1", "chat-2").await.unwrap(), None);

    got.warnings.push("mutated".to_owned());
    listed[0].label = "mutated".to_owned();
    assert_eq!(store.get("run-1").await.unwrap(), Some(first.clone()));
    assert_eq!(store.list_by_chat("chat-1").await.unwrap(), vec![first.clone()]);

    let target = dir.join("runs.json");
    let mut ext = sample_snapshot();
    ext.revision = 2;
    ext.label = "Externally edited V1".to_owned();
    ext.updated_at = 40;
    ext.finished_at = Some(40);
    std::fs::write(&target, json!({ "version": 1, "runs": [second, ext], "pendingChatDeletions": [] }).to_string())
        .unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(store.get("run-1").await.unwrap().unwrap().label, "Externally edited V1");
    assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);

    std::fs::remove_file(&target).unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), None);
    assert!(store.list_by_chat("chat-2").await.unwrap().is_empty());

    let state = MemoryState::empty();
    let fb = controlled_store(state.clone());
    fb.upsert(first.clone()).await.unwrap();
    let before_reads = state.lock().unwrap().read_count;
    assert_eq!(fb.get("run-1").await.unwrap(), Some(first.clone()));
    assert_eq!(fb.get_with_effect_activity("run-1", "chat-1").await.unwrap(), Some((first, Vec::new())));
    assert_eq!(state.lock().unwrap().read_count - before_reads, 2);
    store.close().await.unwrap();
}

// 20
/// ts: ordinary cached reads fail closed when a newer durable generation is unreadable
#[tokio::test]
async fn ordinary_cached_reads_fail_closed_when_newer_generation_unreadable() {
    let initial = format!("{}\n", json!({ "version": 1, "runs": [sample_snapshot()], "pendingChatDeletions": [] }));
    let state = MemoryState::from_str(&initial);
    let store = controlled_store(state.clone());
    assert_eq!(store.get("run-1").await.unwrap(), Some(sample_snapshot()));
    assert_eq!(store.list_by_chat("chat-1").await.unwrap(), vec![sample_snapshot()]);
    assert_eq!(read_history_from_store(&store, "chat-1", "run-1").await.unwrap(), Some(sample_snapshot()));

    let unreadable = format!(
        r#"{{"version":1,"runs":[{}],"pendingChatDeletions":["chat-1"],"pendingChatDeletions":[]}}"#,
        serde_json::to_string(&sample_snapshot()).unwrap()
    );
    {
        let mut g = state.lock().unwrap();
        g.contents = Some(unreadable.as_bytes().to_vec());
        g.generation = "2-1-1-1-1-1-1-1-1".to_owned();
        g.counter = 2;
    }
    assert!(store.get("run-1").await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert!(store.list_by_chat("chat-1").await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert!(
        read_history_from_store(&store, "chat-1", "run-1")
            .await
            .unwrap_err()
            .contains("unreadable evidence and was preserved")
    );
    assert_eq!(state.lock().unwrap().counter, 2);
}

// 21
/// ts: propagates operational read failures without rewriting valid history
#[tokio::test]
async fn propagates_operational_read_failures_without_rewriting_history() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let writer = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    writer.upsert(sample_snapshot()).await.unwrap();
    writer.close().await.unwrap();
    let target = dir.join("runs.json");
    let before = std::fs::read_to_string(&target).unwrap();

    let restarted = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                after_read: Some(Arc::new(|| Err("simulated read failure".to_owned()))),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    assert!(restarted.initialize().await.unwrap_err().0.contains("simulated read failure"));
    assert!(restarted.get("run-1").await.unwrap_err().0.contains("simulated read failure"));
    assert!(restarted.list_by_chat("chat-1").await.unwrap_err().0.contains("simulated read failure"));
    assert!(restarted.pending_chat_deletions().await.unwrap_err().0.contains("simulated read failure"));
    let mut blocked = sample_snapshot();
    blocked.run_id = "run-blocked-by-eio".to_owned();
    blocked.child_id = "child-blocked-by-eio".to_owned();
    assert!(restarted.upsert(blocked).await.unwrap_err().0.contains("simulated read failure"));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), before);
}

// 22
/// ts: serializes concurrent upserts without losing records
#[tokio::test]
async fn serializes_concurrent_upserts_without_losing_records() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = Arc::new(SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default()));
    let mut handles = Vec::new();
    for i in 0..20 {
        let s = store.clone();
        handles.push(tokio::spawn(async move {
            let mut snap = sample_snapshot();
            snap.run_id = format!("run-{}", i + 1);
            snap.child_id = format!("child-{}", i + 1);
            snap.revision = (i + 1) as u64;
            snap.updated_at = 100 + i as i64;
            snap.finished_at = Some(100 + i as i64);
            s.upsert(snap).await.unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    let runs = store.list_by_chat("chat-1").await.unwrap();
    assert_eq!(runs.len(), 20);
    let unique: HashSet<_> = runs.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(unique.len(), 20);
    let mut sorted_ts: Vec<i64> = runs.iter().map(|r| r.updated_at).collect();
    sorted_ts.sort_by(|a, b| b.cmp(a));
    assert_eq!(runs.iter().map(|r| r.updated_at).collect::<Vec<_>>(), sorted_ts);
}

// 23
/// ts: retries a stale native generation without poisoning projector flush or losing concurrent records
#[tokio::test]
async fn retries_stale_native_generation_without_poisoning_projector_flush() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let writer_a = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let writer_b = Arc::new(SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default()));
    writer_b.initialize().await.unwrap();

    let mut concurrent = sample_snapshot();
    concurrent.run_id = "run-concurrent-a".to_owned();
    concurrent.group_id = "generation-concurrent-a:group-1".to_owned();
    concurrent.generation_id = "generation-concurrent-a".to_owned();
    concurrent.child_id = "child-concurrent-a".to_owned();
    concurrent.chat_id = "chat-concurrent-a".to_owned();
    concurrent.workspace_id = "workspace-concurrent-a".to_owned();
    writer_a.upsert(concurrent.clone()).await.unwrap();

    let wb = writer_b.clone();
    let proj = SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-concurrent-b".to_owned(),
        chat_id: "chat-concurrent-b".to_owned(),
        workspace_id: "workspace-concurrent-b".to_owned(),
        persist: Some(Arc::new(move |snap| {
            let wb = wb.clone();
            Box::pin(async move { wb.upsert(snap).await.map(|_| ()).map_err(|e| e.0) })
        })),
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 100)),
    });
    proj.register(RegisterSubagentRunInput {
        run_id: "run-concurrent-b".to_owned(),
        group_id: "generation-concurrent-b:group-1".to_owned(),
        generation_id: "generation-concurrent-b".to_owned(),
        child_id: "child-concurrent-b".to_owned(),
        chat_id: "chat-concurrent-b".to_owned(),
        workspace_id: "workspace-concurrent-b".to_owned(),
        role: SubagentRole::Reviewer,
        label: "Persist concurrent review".to_owned(),
        task: "Preserve independent durable records.".to_owned(),
        model_id: "model-concurrent-b".to_owned(),
        model_selection_source: None,
        context_window: None,
    })
    .unwrap();
    proj.finish(FinishSubagentRunInput {
        run_id: "run-concurrent-b".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("The concurrent persistence retry completed.".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    proj.flush_result().await.unwrap();

    let terminal = proj.snapshots()[0].clone();
    assert_eq!(writer_a.get(&concurrent.run_id).await.unwrap(), Some(concurrent.clone()));
    assert_eq!(writer_a.get(&terminal.run_id).await.unwrap(), Some(terminal.clone()));
    assert_eq!(writer_b.get(&concurrent.run_id).await.unwrap(), Some(concurrent));
    assert_eq!(writer_b.get(&terminal.run_id).await.unwrap(), Some(terminal));
    writer_a.close().await.unwrap();
    writer_b.close().await.unwrap();
}

// 24
/// ts: an ABA private-store pathname swap cannot redirect descriptor-bound history
#[tokio::test]
async fn aba_pathname_swap_cannot_redirect_descriptor_bound_history() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    store.upsert(sample_snapshot()).await.unwrap();

    let original = tmp.path().join("private-runs-original");
    let sentinel_dir = tmp.path().join("private-runs-sentinel");
    let sentinel_target = sentinel_dir.join("runs.json");
    let original_contents = std::fs::read_to_string(dir.join("runs.json")).unwrap();
    std::fs::rename(&dir, &original).unwrap();
    std::fs::create_dir(&sentinel_dir).unwrap();
    std::fs::set_permissions(&sentinel_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(&sentinel_target, "sentinel must survive\n").unwrap();
    std::fs::set_permissions(&sentinel_target, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&sentinel_dir, &dir).unwrap();

    let mut next = sample_snapshot();
    next.run_id = "run-descriptor-bound".to_owned();
    next.child_id = "child-descriptor-bound".to_owned();
    next.updated_at = 30;
    next.finished_at = Some(30);
    store.upsert(next.clone()).await.unwrap();

    assert_eq!(std::fs::read_to_string(&sentinel_target).unwrap(), "sentinel must survive\n");
    let written = std::fs::read_to_string(original.join("runs.json")).unwrap();
    let runs = serde_json::from_str::<serde_json::Value>(&written).unwrap()["runs"].clone();
    assert_eq!(runs, json!([serde_json::to_value(&next).unwrap(), serde_json::to_value(sample_snapshot()).unwrap()]));
    assert_ne!(written, original_contents);
    let tmp_names: Vec<String> = std::fs::read_dir(&sentinel_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp"))
        .collect();
    assert!(tmp_names.is_empty(), "{tmp_names:?}");
    std::fs::remove_file(&dir).unwrap();
    std::fs::rename(&original, &dir).unwrap();
    assert_eq!(store.get("run-descriptor-bound").await.unwrap(), Some(next));
    store.close().await.unwrap();
}

// 25
/// ts: a regular runs.json replacement is preserved by the destination CAS
#[tokio::test]
async fn regular_runs_json_replacement_is_preserved_by_destination_cas() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    store.upsert(sample_snapshot()).await.unwrap();
    let target = dir.join("runs.json");
    let retained = dir.join("retained-original.json");
    std::fs::rename(&target, &retained).unwrap();
    std::fs::write(&target, "regular replacement must survive\n").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();

    let mut rejected = sample_snapshot();
    rejected.run_id = "run-cas-rejected".to_owned();
    rejected.child_id = "child-cas-rejected".to_owned();
    assert!(store.upsert(rejected).await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "regular replacement must survive\n");
    assert!(!std::fs::read_to_string(&retained).unwrap().contains("run-cas-rejected"));
    store.close().await.unwrap();
}

// 26
/// ts: a symlink replacement for runs.json is never followed during replay
#[tokio::test]
async fn symlink_replacement_for_runs_json_is_never_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let writer = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    writer.upsert(sample_snapshot()).await.unwrap();
    let target = dir.join("runs.json");
    std::fs::rename(&target, dir.join("runs-original.json")).unwrap();
    let sentinel = tmp.path().join("outside-sentinel.json");
    std::fs::write(&sentinel, "outside sentinel\n").unwrap();
    std::os::unix::fs::symlink(&sentinel, &target).unwrap();

    let restarted = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    assert!(restarted.initialize().await.is_err());
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "outside sentinel\n");
    assert!(std::fs::symlink_metadata(&target).unwrap().file_type().is_symlink());
}

// 27
/// ts: hardlinked run stores are rejected without mutating the external sentinel
#[tokio::test]
async fn hardlinked_run_stores_are_rejected_without_mutating_sentinel() {
    for is_init in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("private-runs");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let target = dir.join("runs.json");
        let sentinel = tmp.path().join("sentinel.json");
        let contents = format!(
            "{}\n",
            serde_json::to_string_pretty(
                &json!({ "version": 1, "runs": [sample_snapshot()], "pendingChatDeletions": [] })
            )
            .unwrap()
        );
        std::fs::write(&sentinel, &contents).unwrap();
        std::fs::set_permissions(&sentinel, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::fs::hard_link(&sentinel, &target).unwrap();
        let before = std::fs::metadata(&sentinel).unwrap();
        assert_eq!(before.nlink(), 2);

        let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
        if is_init {
            assert!(store.initialize().await.unwrap_err().0.contains("storage changed and was preserved"));
        } else {
            let mut s = sample_snapshot();
            s.run_id = "run-hardlink-rejected".to_owned();
            s.child_id = "child-hardlink-rejected".to_owned();
            s.updated_at = 30;
            s.finished_at = Some(30);
            assert!(store.upsert(s).await.unwrap_err().0.contains("storage changed and was preserved"));
        }
        let after = std::fs::metadata(&sentinel).unwrap();
        let after_target = std::fs::metadata(&target).unwrap();
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), contents);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), contents);
        assert_eq!(after.permissions().mode() & 0o777, before.permissions().mode() & 0o777);
        assert_eq!(after_target.permissions().mode() & 0o777, before.permissions().mode() & 0o777);
        assert_eq!(after.nlink(), 2);
        assert_eq!(after_target.nlink(), 2);
        assert_eq!(after.dev(), before.dev());
        assert_eq!(after.ino(), before.ino());
        assert_eq!(after_target.dev(), before.dev());
        assert_eq!(after_target.ino(), before.ino());
    }
}

// 28
/// ts: syncs staged data and the parent directory before a write is accepted
#[tokio::test]
async fn syncs_staged_data_and_parent_directory_before_write_accepted() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let barriers = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let b1 = barriers.clone();
    let b2 = barriers.clone();
    let store = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                sync_file: Some(Arc::new(move |p| {
                    assert!(p.file_name().unwrap().to_string_lossy().ends_with(".tmp"));
                    b1.lock().unwrap().push("file");
                    Ok(())
                })),
                sync_directory: Some(Arc::new(move |_| {
                    b2.lock().unwrap().push("directory");
                    Ok(())
                })),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    store.upsert(sample_snapshot()).await.unwrap();
    assert_eq!(*barriers.lock().unwrap(), vec!["file", "directory"]);
    assert_eq!(store.get("run-1").await.unwrap(), Some(sample_snapshot()));
}

// 29
/// ts: does not install an atomic target when staged-file sync fails
#[tokio::test]
async fn does_not_install_target_when_staged_file_sync_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                sync_file: Some(Arc::new(|_| Err("simulated staged sync failure".to_owned()))),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    assert!(store.upsert(sample_snapshot()).await.unwrap_err().0.contains("simulated staged sync failure"));
    assert!(!dir.join("runs.json").exists());
    let tmps: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(tmps.is_empty());
}

// 30
/// ts: does not acknowledge a rename whose directory sync fails
#[tokio::test]
async fn does_not_acknowledge_rename_whose_directory_sync_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                sync_directory: Some(Arc::new(|_| Err("simulated directory sync failure".to_owned()))),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    assert!(store.upsert(sample_snapshot()).await.unwrap_err().0.contains("simulated directory sync failure"));
    let installed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("runs.json")).unwrap()).unwrap();
    assert_eq!(installed["runs"].as_array().unwrap().len(), 1);
}

// 31
/// ts: retries a pending post-rename directory sync before accepting the target
#[tokio::test]
async fn retries_pending_post_rename_directory_sync_before_accepting_target() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let syncs = Arc::new(AtomicUsize::new(0));
    let s2 = syncs.clone();
    let store = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                sync_directory: Some(Arc::new(move |_| {
                    if s2.fetch_add(1, Ordering::AcqRel) == 0 {
                        Err("simulated first directory sync failure".to_owned())
                    } else {
                        Ok(())
                    }
                })),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    assert!(store.upsert(sample_snapshot()).await.unwrap_err().0.contains("simulated first directory sync failure"));
    store.initialize().await.unwrap();
    assert_eq!(syncs.load(Ordering::Acquire), 2);
    assert_eq!(store.get("run-1").await.unwrap(), Some(sample_snapshot()));
}

// 32
/// ts: a live fsync retry never performs restart reconciliation
#[tokio::test]
async fn live_fsync_retry_never_performs_restart_reconciliation() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let syncs = Arc::new(AtomicUsize::new(0));
    let s2 = syncs.clone();
    let store = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                sync_directory: Some(Arc::new(move |_| {
                    if s2.fetch_add(1, Ordering::AcqRel) == 0 {
                        Err("simulated live directory sync failure".to_owned())
                    } else {
                        Ok(())
                    }
                })),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let mut running = sample_snapshot();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    assert!(store.upsert(running.clone()).await.unwrap_err().0.contains("simulated live directory sync failure"));

    let mut progressed = running;
    progressed.revision = 2;
    progressed.activity = Some("Still running in this process".to_owned());
    progressed.updated_at = 30;
    store.upsert(progressed).await.unwrap();
    let persisted = store.get("run-1").await.unwrap().unwrap();
    assert_eq!(persisted.state, SubagentRunState::Running);
    assert_eq!(persisted.revision, 2);
    assert_eq!(persisted.activity.as_deref(), Some("Still running in this process"));
    assert_eq!(persisted.finished_at, None);
}

// 33
/// ts: startup durably removes only crash-left staging files owned by the run store
#[tokio::test]
async fn startup_durably_removes_only_crash_left_staging_files_owned_by_run_store() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let stale = dir.join(".runs.json.00000000-0000-4000-8000-000000000000.tmp");
    let symlinked = dir.join(".runs.json.00000000-0000-4000-8000-000000000001.tmp");
    let unrelated = dir.join(".runs.json.crash.tmp");
    let outside = tmp.path().join("outside-sentinel");
    std::fs::write(&stale, json!({ "version": 1, "runs": [sample_snapshot()] }).to_string()).unwrap();
    std::fs::write(&unrelated, "not owned by the atomic writer").unwrap();
    std::fs::write(&outside, "outside must survive").unwrap();
    std::os::unix::fs::symlink(&outside, &symlinked).unwrap();

    let dir_syncs = Arc::new(AtomicUsize::new(0));
    let ds = dir_syncs.clone();
    let store = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                sync_directory: Some(Arc::new(move |_| {
                    ds.fetch_add(1, Ordering::AcqRel);
                    Ok(())
                })),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    store.initialize().await.unwrap();
    assert!(!stale.exists());
    assert_eq!(std::fs::read_to_string(&unrelated).unwrap(), "not owned by the atomic writer");
    assert!(std::fs::symlink_metadata(&symlinked).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside must survive");
    assert_eq!(dir_syncs.load(Ordering::Acquire), 1);
    assert!(store.list_by_chat("chat-1").await.unwrap().is_empty());
}

// 34
/// ts: retries the staging-cleanup directory sync even after the stale file is gone
#[tokio::test]
async fn retries_staging_cleanup_directory_sync_even_after_stale_file_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let stale = dir.join(".runs.json.00000000-0000-4000-8000-000000000000.tmp");
    std::fs::write(&stale, "private crash-left data").unwrap();

    let dir_syncs = Arc::new(AtomicUsize::new(0));
    let ds = dir_syncs.clone();
    let store = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                sync_directory: Some(Arc::new(move |_| {
                    if ds.fetch_add(1, Ordering::AcqRel) == 0 {
                        Err("simulated staging cleanup sync failure".to_owned())
                    } else {
                        Ok(())
                    }
                })),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    assert!(store.initialize().await.unwrap_err().0.contains("simulated staging cleanup sync failure"));
    assert!(!stale.exists());
    store.initialize().await.unwrap();
    assert_eq!(dir_syncs.load(Ordering::Acquire), 2);
    assert!(store.list_by_chat("chat-1").await.unwrap().is_empty());
}

// 35
/// ts: duplicate JSON keys fail closed before recovery authority can be normalized
#[tokio::test]
async fn duplicate_json_keys_fail_closed_before_recovery_authority_normalized() {
    let valid = serde_json::to_string(&sample_snapshot()).unwrap();
    let cases = [
        format!(r#"{{"version":1,"runs":[{valid}],"pendingChatDeletions":["chat-1"],"pendingChatDeletions":[]}}"#),
        format!(r#"{{"version":1,"\u0076ersion":1,"runs":[{valid}],"pendingChatDeletions":[]}}"#),
        format!(
            r#"{{"version":1,"runs":[{},"w\u0061rnings":[]}}],"pendingChatDeletions":[]}}"#,
            &valid[..valid.len() - 1]
        ),
    ];
    for c in cases {
        let state = MemoryState::from_str(&c);
        let store = controlled_store(state.clone());
        assert!(store.initialize().await.unwrap_err().0.contains("unreadable evidence and was preserved"));
        assert!(store.get("run-1").await.unwrap_err().0.contains("unreadable evidence and was preserved"));
        let g = state.lock().unwrap();
        assert_eq!(g.contents.as_deref(), Some(c.as_bytes()));
        assert_eq!(g.counter, 1);
    }
}

// 36
/// ts: a duplicate-key store recovers only after byte-exact external repair
#[tokio::test]
async fn duplicate_key_store_recovers_only_after_byte_exact_external_repair() {
    let valid = serde_json::to_string(&sample_snapshot()).unwrap();
    let corrupted = format!(
        "{}\n",
        format_args!(r#"{{"version":1,"runs":[{valid}],"pendingChatDeletions":["chat-1"],"pendingChatDeletions":[]}}"#)
    );
    let state = MemoryState::from_str(&corrupted);
    let store = controlled_store(state.clone());
    assert!(store.initialize().await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert_eq!(state.lock().unwrap().contents.as_deref(), Some(corrupted.as_bytes()));
    let repaired = format!("{}\n", json!({ "version": 1, "runs": [sample_snapshot()], "pendingChatDeletions": [] }));
    {
        let mut g = state.lock().unwrap();
        g.contents = Some(repaired.as_bytes().to_vec());
        g.generation = "2-1-1-1-1-1-1-1-1".to_owned();
        g.counter = 2;
    }
    store.initialize().await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), Some(sample_snapshot()));
    assert_eq!(state.lock().unwrap().contents.as_deref(), Some(repaired.as_bytes()));
    assert_eq!(state.lock().unwrap().counter, 2);
}

// 37
/// ts: invalid UTF-8 blocks every run-store path until byte-exact external repair
#[tokio::test]
async fn invalid_utf8_blocks_every_run_store_path_until_repair() {
    assert_unreadable_deletion_evidence_blocks_restart(|contents| {
        let mut corrupted = contents.to_vec();
        let needle = b"pendingChatDeletions";
        let pos = corrupted.windows(needle.len()).position(|w| w == needle).unwrap();
        corrupted[pos + "pendingChat".len()] = 0x80;
        // Inside a JSON property name, replacement decoding would still parse but would hide
        // the recovery-authoritative field and report no deletion.
        let lossily_decoded: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&corrupted)).unwrap();
        assert!(lossily_decoded.get("pendingChatDeletions").is_none());
        corrupted
    })
    .await;
}

// 38
/// ts: malformed JSON remains blocked and untouched until repaired
#[tokio::test]
async fn malformed_json_remains_blocked_and_untouched_until_repaired() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("runs.json");
    std::fs::write(&target, "{invalid json").unwrap();
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    assert!(store.initialize().await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert!(store.get("run-1").await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert!(store.upsert(sample_snapshot()).await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert!(store.pending_chat_deletions().await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "{invalid json");

    let repaired = format!("{}\n", json!({ "version": 1, "runs": [sample_snapshot()], "pendingChatDeletions": [] }));
    std::fs::write(&target, &repaired).unwrap();
    store.initialize().await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), Some(sample_snapshot()));
}

// 39
/// ts: a marker-bearing database with an invalid root shape fails closed
#[tokio::test]
async fn marker_bearing_database_with_invalid_root_shape_fails_closed() {
    let contents = format!("{}\n", json!({ "version": 99, "runs": "malformed", "pendingChatDeletions": ["chat-1"] }));
    let state = MemoryState::from_str(&contents);
    let store = controlled_store(state.clone());
    assert!(store.initialize().await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert!(store.pending_chat_deletions().await.unwrap_err().0.contains("unreadable evidence and was preserved"));
    assert_eq!(state.lock().unwrap().counter, 1);
}

// 40
/// ts: an oversized marker-bearing store blocks restart without reopening the chat
#[tokio::test]
async fn oversized_marker_bearing_store_blocks_restart_without_reopening_chat() {
    assert_unreadable_deletion_evidence_blocks_restart(|contents| {
        let mut out = contents.to_vec();
        let pad = MAX_SUBAGENT_RUN_STORE_BYTES - contents.len() + 1;
        out.resize(contents.len() + pad, b' ');
        out
    })
    .await;
}

// 41
/// ts: marker-bearing syntax corruption blocks restart without reopening the chat
#[tokio::test]
async fn marker_bearing_syntax_corruption_blocks_restart_without_reopening_chat() {
    assert_unreadable_deletion_evidence_blocks_restart(|contents| contents[..contents.len() - 2].to_vec()).await;
}

// 42
/// ts: over-cap valid pending deletion state fails closed without dropping a marker
#[tokio::test]
async fn over_cap_valid_pending_deletion_state_fails_closed_without_dropping_marker() {
    let over: Vec<String> = (0..=MAX_SUBAGENT_CHAT_TOMBSTONES).map(|i| format!("chat-over-cap-{i}")).collect();
    let contents = format!("{}\n", json!({ "version": 1, "runs": [], "pendingChatDeletions": over }));
    let state = MemoryState::from_str(&contents);
    let store = controlled_store(state.clone());
    assert!(store.initialize().await.unwrap_err().0.contains("Too many subagent chat deletions require recovery"));
    assert_eq!(state.lock().unwrap().counter, 1);
}

// 43
/// ts: structurally malformed pending deletion state fails closed without rewriting
#[tokio::test]
async fn structurally_malformed_pending_deletion_state_fails_closed_without_rewriting() {
    let contents =
        format!("{}\n", json!({ "version": 1, "runs": [sample_snapshot()], "pendingChatDeletions": "chat-1" }));
    let state = MemoryState::from_str(&contents);
    let store = controlled_store(state.clone());
    assert!(store.initialize().await.unwrap_err().0.contains("Invalid pending subagent chat deletion state"));
    assert_eq!(state.lock().unwrap().counter, 1);
}

// 44
/// ts: requires revisions to increase for changed snapshots
#[tokio::test]
async fn requires_revisions_to_increase_for_changed_snapshots() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let mut running = sample_snapshot();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    store.upsert(running.clone()).await.unwrap();

    let mut same_rev = running.clone();
    same_rev.activity = Some("Changed without revision".to_owned());
    assert!(store.upsert(same_rev).await.unwrap_err().0.contains("revisions must increase"));

    let mut next_rev = running;
    next_rev.revision = 2;
    next_rev.activity = Some("Finished review".to_owned());
    next_rev.updated_at = 30;
    store.upsert(next_rev).await.unwrap();
    let got = store.get("run-1").await.unwrap().unwrap();
    assert_eq!(got.revision, 2);
    assert_eq!(got.activity.as_deref(), Some("Finished review"));
}

// 45
/// ts: requires lifecycle states and aggregate counters to move forward
#[tokio::test]
async fn requires_lifecycle_states_and_aggregate_counters_to_move_forward() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let mut queued = sample_snapshot();
    queued.state = SubagentRunState::Queued;
    queued.finished_at = None;
    queued.turns = 0;
    queued.tools = 0;
    queued.tokens = 0;
    queued.milestones = Some(Vec::new());
    store.upsert(queued).await.unwrap();

    let mut running = sample_snapshot();
    running.revision = 2;
    running.state = SubagentRunState::Running;
    running.updated_at = 21;
    running.finished_at = None;
    running.turns = 1;
    running.tools = 1;
    running.tokens = 10;
    running.milestones = Some(vec![SubagentMilestoneKind::Reading, SubagentMilestoneKind::Searching]);
    store.upsert(running.clone()).await.unwrap();

    let mut back_state = running.clone();
    back_state.revision = 3;
    back_state.state = SubagentRunState::Starting;
    back_state.updated_at = 22;
    assert!(store.upsert(back_state).await.unwrap_err().0.contains("lifecycle cannot move backward"));

    let mut back_miles = running.clone();
    back_miles.revision = 3;
    back_miles.updated_at = 22;
    back_miles.milestones = Some(vec![SubagentMilestoneKind::Searching]);
    assert!(store.upsert(back_miles).await.unwrap_err().0.contains("lifecycle cannot move backward"));

    let mut back_turns = running;
    back_turns.revision = 3;
    back_turns.updated_at = 22;
    back_turns.turns = 0;
    assert!(store.upsert(back_turns).await.unwrap_err().0.contains("lifecycle cannot move backward"));
}

// 46
/// ts: does not let a later revision move a run between owners
#[tokio::test]
async fn does_not_let_later_revision_move_run_between_owners() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    store.upsert(sample_snapshot()).await.unwrap();
    let mut moved = sample_snapshot();
    moved.revision = 2;
    moved.chat_id = "chat-2".to_owned();
    moved.workspace_id = "workspace-2".to_owned();
    moved.updated_at = 30;
    moved.finished_at = Some(30);
    assert!(store.upsert(moved).await.unwrap_err().0.contains("identity cannot change"));
    assert_eq!(store.get("run-1").await.unwrap().unwrap().chat_id, "chat-1");
    assert!(store.list_by_chat("chat-2").await.unwrap().is_empty());
}

// 47
/// ts: does not let a later revision rewrite immutable metadata or revive terminal work
#[tokio::test]
async fn does_not_let_later_revision_rewrite_immutable_metadata_or_revive_terminal_work() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    store.upsert(sample_snapshot()).await.unwrap();

    let mut renamed = sample_snapshot();
    renamed.revision = 2;
    renamed.label = "Rewritten label".to_owned();
    renamed.updated_at = 30;
    renamed.finished_at = Some(30);
    assert!(store.upsert(renamed).await.unwrap_err().0.contains("identity cannot change"));

    let mut revived = sample_snapshot();
    revived.revision = 2;
    revived.state = SubagentRunState::Running;
    revived.updated_at = 30;
    revived.finished_at = None;
    assert!(store.upsert(revived).await.unwrap_err().0.contains("lifecycle cannot move backward"));
}

// 48
/// ts: reconciles persisted active children to interrupted exactly once
#[tokio::test]
async fn reconciles_persisted_active_children_to_interrupted_exactly_once() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let writer = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    for (idx, (name, st)) in [
        ("queued", SubagentRunState::Queued),
        ("starting", SubagentRunState::Starting),
        ("running", SubagentRunState::Running),
    ]
    .into_iter()
    .enumerate()
    {
        let mut s = sample_snapshot();
        s.run_id = format!("run-{name}");
        s.child_id = format!("child-{name}");
        s.revision = (idx + 1) as u64;
        s.state = st;
        s.updated_at = 20 + idx as i64;
        s.finished_at = None;
        writer.upsert(s).await.unwrap();
    }
    writer.close().await.unwrap();

    let clock = Arc::new(Mutex::new(100i64));
    let c2 = clock.clone();
    let restarted = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options { now: Some(Arc::new(move || *c2.lock().unwrap())), ..Default::default() },
    );
    restarted.initialize().await.unwrap();
    *clock.lock().unwrap() = 150;
    let startup_persisted: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("runs.json")).unwrap()).unwrap();
    let persisted_runs = startup_persisted["runs"].as_array().unwrap();
    assert_eq!(persisted_runs.len(), 3);
    assert!(
        persisted_runs
            .iter()
            .all(|run| run["state"] == "interrupted" && run["updatedAt"] == 100 && run["finishedAt"] == 100)
    );
    let reconciled = restarted.list_by_chat("chat-1").await.unwrap();
    assert_eq!(reconciled.len(), 3);
    for run in &reconciled {
        assert_eq!(run.state, SubagentRunState::Interrupted);
        assert_eq!(run.updated_at, 100);
        assert_eq!(run.finished_at, Some(100));
        assert_eq!(run.activity.as_deref(), Some("Interrupted after Aiden restarted."));
        let orig_rev = match run.run_id.as_str() {
            "run-queued" => 1,
            "run-starting" => 2,
            _ => 3,
        };
        assert_eq!(run.revision, orig_rev + 1);
    }

    let opened_again =
        SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options { now: Some(Arc::new(|| 200)), ..Default::default() });
    assert_eq!(opened_again.list_by_chat("chat-1").await.unwrap(), reconciled);
}

// 49
/// ts: scrubs an active maximum revision instead of blocking restart
#[tokio::test]
async fn scrubs_active_maximum_revision_instead_of_blocking_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir_all(&dir).unwrap();
    let mut maxed = sample_snapshot();
    maxed.state = SubagentRunState::Running;
    maxed.revision = 9_007_199_254_740_991; // Number.MAX_SAFE_INTEGER
    maxed.finished_at = None;
    std::fs::write(dir.join("runs.json"), json!({ "version": 1, "runs": [maxed] }).to_string()).unwrap();

    let restarted =
        SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options { now: Some(Arc::new(|| 100)), ..Default::default() });
    restarted.initialize().await.unwrap();
    assert!(restarted.list_by_chat("chat-1").await.unwrap().is_empty());
    let persisted: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("runs.json")).unwrap()).unwrap();
    assert_eq!(persisted, json!({ "version": 1, "runs": [], "pendingChatDeletions": [] }));
}

// 50
/// ts: history capacity never evicts runs still owned by retained chats
#[tokio::test]
async fn history_capacity_never_evicts_runs_still_owned_by_retained_chats() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options { max_runs: 2, ..Default::default() });
    let mut oldest = sample_snapshot();
    oldest.run_id = "run-old".to_owned();
    oldest.child_id = "child-old".to_owned();
    oldest.chat_id = "chat-old".to_owned();
    store.upsert(oldest.clone()).await.unwrap();

    let mut newer = sample_snapshot();
    newer.run_id = "run-new".to_owned();
    newer.child_id = "child-new".to_owned();
    newer.chat_id = "chat-new".to_owned();
    newer.updated_at = 40;
    newer.finished_at = Some(40);
    store.upsert(newer).await.unwrap();

    let mut third = sample_snapshot();
    third.run_id = "run-third".to_owned();
    third.child_id = "child-third".to_owned();
    third.chat_id = "chat-third".to_owned();
    third.updated_at = 50;
    third.finished_at = Some(50);
    assert!(store.upsert(third.clone()).await.unwrap_err().0.contains("history is at capacity"));
    assert_eq!(store.get("run-old").await.unwrap(), Some(oldest));
    assert_eq!(store.get("run-third").await.unwrap(), None);

    store.delete_chat("chat-old").await.unwrap();
    store.upsert(third).await.unwrap();
    assert_eq!(store.get("run-third").await.unwrap().unwrap().chat_id, "chat-third");
}

// 51
/// ts: capacity rejection preserves older history when the wall clock moves backward
#[tokio::test]
async fn capacity_rejection_preserves_older_history_when_wall_clock_moves_backward() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options { max_runs: 1, ..Default::default() });
    let mut before = sample_snapshot();
    before.run_id = "run-before-rollback".to_owned();
    before.child_id = "child-before-rollback".to_owned();
    before.updated_at = 200;
    before.finished_at = Some(200);
    store.upsert(before.clone()).await.unwrap();

    let mut after = sample_snapshot();
    after.run_id = "run-after-rollback".to_owned();
    after.child_id = "child-after-rollback".to_owned();
    after.updated_at = 100;
    after.finished_at = Some(100);
    assert!(store.upsert(after).await.unwrap_err().0.contains("history is at capacity"));
    assert_eq!(store.get("run-before-rollback").await.unwrap(), Some(before));
    assert_eq!(store.get("run-after-rollback").await.unwrap(), None);
}

// 52
/// ts: deletes all inspector history belonging to a chat
#[tokio::test]
async fn deletes_all_inspector_history_belonging_to_a_chat() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    store.upsert(sample_snapshot()).await.unwrap();
    let mut other = sample_snapshot();
    other.run_id = "run-other-chat".to_owned();
    other.child_id = "child-other-chat".to_owned();
    other.chat_id = "chat-2".to_owned();
    store.upsert(other).await.unwrap();

    store.delete_chat("chat-1").await.unwrap();
    store.flush().await.unwrap();
    assert!(store.list_by_chat("chat-1").await.unwrap().is_empty());
    let chat2: Vec<_> = store.list_by_chat("chat-2").await.unwrap().into_iter().map(|r| r.run_id).collect();
    assert_eq!(chat2, vec!["run-other-chat"]);
    assert!(!std::fs::read_to_string(dir.join("runs.json")).unwrap().contains("\"chatId\": \"chat-1\""));
}

// 53
/// ts: chat deletion tombstones reject late projector snapshots
#[tokio::test]
async fn chat_deletion_tombstones_reject_late_projector_snapshots() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let mut running = sample_snapshot();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    store.upsert(running).await.unwrap();

    store.delete_chat("chat-1").await.unwrap();
    let mut late = sample_snapshot();
    late.revision = 2;
    late.updated_at = 30;
    late.finished_at = Some(30);
    assert!(store.upsert(late).await.unwrap_err().0.contains("no longer available"));
    assert!(store.list_by_chat("chat-1").await.unwrap().is_empty());
}

// 54
/// ts: pending chat-deletion tombstones have a hard bound
#[tokio::test]
async fn pending_chat_deletion_tombstones_have_hard_bound() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    for i in 0..MAX_SUBAGENT_CHAT_TOMBSTONES {
        store.delete_chat(&format!("chat-delete-{i}")).await.unwrap();
    }
    assert!(
        store
            .delete_chat("chat-delete-overflow")
            .await
            .unwrap_err()
            .0
            .contains("Too many subagent history deletions are pending")
    );
    store.complete_chat_deletion("chat-delete-0").await.unwrap();
    store.delete_chat("chat-delete-after-release").await.unwrap();
}

// 55
/// ts: pending deletion intent scrubs same-chat runs before completion clears it
#[tokio::test]
async fn pending_deletion_intent_scrubs_same_chat_runs_before_completion_clears_it() {
    let contents =
        format!("{}\n", json!({ "version": 1, "runs": [sample_snapshot()], "pendingChatDeletions": ["chat-1"] }));
    let state = MemoryState::from_str(&contents);
    let store = controlled_store(state.clone());
    store.initialize().await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), None);
    assert_eq!(store.pending_chat_deletions().await.unwrap(), vec!["chat-1".to_owned()]);
    store.complete_chat_deletion("chat-1").await.unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(state.lock().unwrap().contents.as_ref().unwrap()).unwrap();
    assert_eq!(parsed, json!({ "version": 1, "runs": [], "pendingChatDeletions": [] }));
}

// 56
/// ts: pending deletion normalization filters and deduplicates before enforcing its cap
#[tokio::test]
async fn pending_deletion_normalization_filters_and_deduplicates_before_cap() {
    let mut pending: Vec<serde_json::Value> = (0..MAX_SUBAGENT_CHAT_TOMBSTONES + 8).map(|_| json!(null)).collect();
    for _ in 0..MAX_SUBAGENT_CHAT_TOMBSTONES + 8 {
        pending.push(json!("chat-duplicate"));
    }
    pending.push(json!("chat-1"));
    pending.push(json!("chat-1"));
    let contents =
        format!("{}\n", json!({ "version": 1, "runs": [sample_snapshot()], "pendingChatDeletions": pending }));
    let state = MemoryState::from_str(&contents);
    let store = controlled_store(state.clone());
    store.initialize().await.unwrap();
    assert_eq!(store.pending_chat_deletions().await.unwrap(), vec!["chat-duplicate".to_owned(), "chat-1".to_owned()]);
    assert_eq!(store.get("run-1").await.unwrap(), None);
    let parsed: serde_json::Value = serde_json::from_slice(state.lock().unwrap().contents.as_ref().unwrap()).unwrap();
    assert_eq!(parsed["runs"], json!([]));
    assert_eq!(parsed["pendingChatDeletions"], json!(["chat-duplicate", "chat-1"]));
}

// 57
/// ts: a synchronous chat tombstone revokes queued and in-flight private-history reads
#[tokio::test]
async fn synchronous_chat_tombstone_revokes_queued_and_in_flight_history_reads() {
    let contents = format!("{}\n", json!({ "version": 1, "runs": [sample_snapshot()], "pendingChatDeletions": [] }));
    let state = MemoryState::from_str(&contents);
    let read_started = Arc::new(Notify::new());
    let release_read = Arc::new(Notify::new());
    state.lock().unwrap().pause_first_read = Some((read_started.clone(), release_read.clone()));
    let store = Arc::new(controlled_store(state));

    let s1 = store.clone();
    let in_flight_get = tokio::spawn(async move { s1.get("run-1").await.unwrap() });
    let s2 = store.clone();
    let queued_list = tokio::spawn(async move { s2.list_by_chat("chat-1").await.unwrap() });
    read_started.notified().await;
    let s3 = store.clone();
    let deletion = tokio::spawn(async move { s3.delete_chat("chat-1").await.unwrap() });
    tokio::task::yield_now().await;
    release_read.notify_waiters();

    assert_eq!(in_flight_get.await.unwrap(), None);
    assert!(queued_list.await.unwrap().is_empty());
    deletion.await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), None);
    assert!(store.list_by_chat("chat-1").await.unwrap().is_empty());
}

// 58
/// ts: a stale cross-instance writer cannot resurrect a chat after its deletion tombstone wins
#[tokio::test]
async fn stale_cross_instance_writer_cannot_resurrect_chat_after_tombstone_wins() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let seed = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let mut running = sample_snapshot();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    seed.upsert(running).await.unwrap();
    seed.close().await.unwrap();

    let (tx_pause, rx_pause) = std::sync::mpsc::channel::<()>();
    let (tx_release, rx_release) = std::sync::mpsc::channel::<()>();
    let rx_release = Arc::new(Mutex::new(rx_release));
    let syncs = Arc::new(AtomicUsize::new(0));
    let s2 = syncs.clone();
    let stale_writer = Arc::new(SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                sync_file: Some(Arc::new(move |_| {
                    if s2.fetch_add(1, Ordering::AcqRel) == 0 {
                        let _ = tx_pause.send(());
                        let _ = rx_release.lock().unwrap().recv();
                    }
                    Ok(())
                })),
                ..Default::default()
            },
            ..Default::default()
        },
    ));
    let deleting = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let cached_runs = stale_writer.list_by_chat("chat-1").await.unwrap();
    assert_eq!(cached_runs.len(), 1);
    assert_eq!(cached_runs[0].run_id, "run-1");
    assert_eq!(cached_runs[0].state, SubagentRunState::Running);

    let sw = stale_writer.clone();
    let stale_handle = tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Handle::current();
        let mut comp = sample_snapshot();
        comp.revision = 2;
        comp.updated_at = 30;
        comp.finished_at = Some(30);
        rt.block_on(sw.upsert(comp))
    });
    tokio::task::spawn_blocking(move || rx_pause.recv()).await.unwrap().unwrap();
    deleting.delete_chat("chat-1").await.unwrap();
    let _ = tx_release.send(());

    assert!(stale_handle.await.unwrap().unwrap_err().0.contains("no longer available"));
    assert_eq!(syncs.load(Ordering::Acquire), 1);
    assert_eq!(stale_writer.get("run-1").await.unwrap(), None);
    assert!(stale_writer.list_by_chat("chat-1").await.unwrap().is_empty());
    assert_eq!(stale_writer.pending_chat_deletions().await.unwrap(), vec!["chat-1".to_owned()]);
    stale_writer.close().await.unwrap();
    deleting.close().await.unwrap();
}

// 59
/// ts: native cross-instance deletion revokes cached get, list, and history reads
#[tokio::test]
async fn native_cross_instance_deletion_revokes_cached_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let seed = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    seed.upsert(sample_snapshot()).await.unwrap();
    seed.close().await.unwrap();

    let get_reader = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let list_reader = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let history_reader = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let deleting = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());

    assert_eq!(get_reader.get("run-1").await.unwrap(), Some(sample_snapshot()));
    assert_eq!(list_reader.list_by_chat("chat-1").await.unwrap(), vec![sample_snapshot()]);
    assert_eq!(read_history_from_store(&history_reader, "chat-1", "run-1").await.unwrap(), Some(sample_snapshot()));

    deleting.delete_chat("chat-1").await.unwrap();
    assert_eq!(get_reader.get("run-1").await.unwrap(), None);
    assert!(list_reader.list_by_chat("chat-1").await.unwrap().is_empty());
    assert_eq!(read_history_from_store(&history_reader, "chat-1", "run-1").await.unwrap(), None);
}

// 60
/// ts: cross-store completion releases a committed tombstone
#[tokio::test]
async fn cross_store_completion_releases_committed_tombstone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    store.upsert(sample_snapshot()).await.unwrap();
    store.delete_chat("chat-1").await.unwrap();
    store.complete_chat_deletion("chat-1").await.unwrap();

    let mut replacement = sample_snapshot();
    replacement.run_id = "run-replacement".to_owned();
    replacement.child_id = "child-replacement".to_owned();
    store.upsert(replacement.clone()).await.unwrap();
    assert_eq!(store.get("run-replacement").await.unwrap(), Some(replacement));
}

// 61
/// ts: pre-rename chat-deletion failure releases only its provisional tombstone
#[tokio::test]
async fn pre_rename_chat_deletion_failure_releases_only_provisional_tombstone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let syncs = Arc::new(AtomicUsize::new(0));
    let s2 = syncs.clone();
    let store = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                sync_file: Some(Arc::new(move |_| {
                    if s2.fetch_add(1, Ordering::AcqRel) == 1 {
                        Err("simulated delete staged sync failure".to_owned())
                    } else {
                        Ok(())
                    }
                })),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let mut running = sample_snapshot();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    store.upsert(running).await.unwrap();

    assert!(store.delete_chat("chat-1").await.unwrap_err().0.contains("simulated delete staged sync failure"));
    let mut comp = sample_snapshot();
    comp.revision = 2;
    comp.updated_at = 30;
    comp.finished_at = Some(30);
    store.upsert(comp.clone()).await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), Some(comp));
    assert!(store.pending_chat_deletions().await.unwrap().is_empty());
}

// 62
/// ts: post-rename chat-deletion failure retains its durable intent and tombstone
#[tokio::test]
async fn post_rename_chat_deletion_failure_retains_durable_intent_and_tombstone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    let syncs = Arc::new(AtomicUsize::new(0));
    let s2 = syncs.clone();
    let store = SubagentRunStoreV1::new(
        &dir,
        SubagentRunStoreV1Options {
            hooks: NativeRunStoreHooks {
                sync_directory: Some(Arc::new(move |_| {
                    if s2.fetch_add(1, Ordering::AcqRel) == 1 {
                        Err("simulated delete directory sync failure".to_owned())
                    } else {
                        Ok(())
                    }
                })),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let mut running = sample_snapshot();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    store.upsert(running).await.unwrap();

    assert!(store.delete_chat("chat-1").await.unwrap_err().0.contains("simulated delete directory sync failure"));
    let mut comp = sample_snapshot();
    comp.revision = 2;
    comp.updated_at = 30;
    comp.finished_at = Some(30);
    assert!(store.upsert(comp).await.unwrap_err().0.contains("no longer available"));
    store.delete_chat("chat-1").await.unwrap();
    assert_eq!(store.pending_chat_deletions().await.unwrap(), vec!["chat-1".to_owned()]);
    store.complete_chat_deletion("chat-1").await.unwrap();

    let mut replacement = sample_snapshot();
    replacement.run_id = "run-replacement".to_owned();
    replacement.child_id = "child-replacement".to_owned();
    store.upsert(replacement.clone()).await.unwrap();
    assert_eq!(store.get("run-replacement").await.unwrap(), Some(replacement));
}

// 63
/// ts: a pre-install deletion failure releases only after durable absence is proven
#[tokio::test]
async fn pre_install_deletion_failure_releases_only_after_durable_absence_proven() {
    let state = MemoryState::empty();
    let store = controlled_store(state.clone());
    let mut running = sample_snapshot();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    store.upsert(running).await.unwrap();

    state.lock().unwrap().next_write_failure = Some(NextWriteFailure::BeforeInstall);
    assert!(store.delete_chat("chat-1").await.unwrap_err().0.contains("pre-install write failure"));
    let mut comp = sample_snapshot();
    comp.revision = 2;
    comp.updated_at = 30;
    comp.finished_at = Some(30);
    store.upsert(comp.clone()).await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), Some(comp));
    assert!(store.pending_chat_deletions().await.unwrap().is_empty());
}

// 64
/// ts: an installed deletion whose acknowledgement fails remains fail-closed and restart-recoverable
#[tokio::test]
async fn installed_deletion_whose_ack_fails_remains_fail_closed_and_restart_recoverable() {
    let state = MemoryState::empty();
    let store = Arc::new(controlled_store(state.clone()));
    let mut running = sample_snapshot();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    store.upsert(running).await.unwrap();

    state.lock().unwrap().next_write_failure = Some(NextWriteFailure::AfterInstall);
    let s1 = store.clone();
    let del_handle = tokio::spawn(async move { s1.delete_chat("chat-1").await });
    let s2 = store.clone();
    let comp_handle = tokio::spawn(async move {
        let mut comp = sample_snapshot();
        comp.revision = 2;
        comp.updated_at = 30;
        comp.finished_at = Some(30);
        s2.upsert(comp).await
    });
    assert!(del_handle.await.unwrap().unwrap_err().0.contains("post-install acknowledgement failure"));
    assert!(comp_handle.await.unwrap().unwrap_err().0.contains("no longer available"));

    let installed: serde_json::Value =
        serde_json::from_slice(state.lock().unwrap().contents.as_ref().unwrap()).unwrap();
    assert_eq!(installed["pendingChatDeletions"], json!(["chat-1"]));
    assert_eq!(installed["runs"], json!([]));
    assert_eq!(store.pending_chat_deletions().await.unwrap(), vec!["chat-1".to_owned()]);
    let mut late = sample_snapshot();
    late.run_id = "run-late".to_owned();
    late.child_id = "child-late".to_owned();
    assert!(store.upsert(late).await.unwrap_err().0.contains("no longer available"));

    store.delete_chat("chat-1").await.unwrap();
    let restarted = controlled_store(state);
    restarted.initialize().await.unwrap();
    assert_eq!(restarted.pending_chat_deletions().await.unwrap(), vec!["chat-1".to_owned()]);
    let mut reconciled = Vec::new();
    reconcile_pending_chat_deletions(&restarted, |cid| {
        reconciled.push(cid);
        async { Ok(()) }
    })
    .await
    .unwrap();
    assert_eq!(reconciled, vec!["chat-1".to_owned()]);
    assert!(restarted.pending_chat_deletions().await.unwrap().is_empty());

    let mut replacement = sample_snapshot();
    replacement.run_id = "run-replacement".to_owned();
    replacement.child_id = "child-replacement".to_owned();
    restarted.upsert(replacement.clone()).await.unwrap();
    assert_eq!(restarted.get("run-replacement").await.unwrap(), Some(replacement));
}

// 65
/// ts: an ordinary fresh read can prove absence after an indeterminate pre-install failure
#[tokio::test]
async fn ordinary_fresh_read_can_prove_absence_after_indeterminate_pre_install_failure() {
    let state = MemoryState::empty();
    let store = controlled_store(state.clone());
    let mut running = sample_snapshot();
    running.state = SubagentRunState::Running;
    running.finished_at = None;
    store.upsert(running).await.unwrap();

    {
        let mut g = state.lock().unwrap();
        g.next_write_failure = Some(NextWriteFailure::BeforeInstall);
        g.read_failures = 1;
    }
    assert!(store.delete_chat("chat-1").await.unwrap_err().0.contains("pre-install write failure"));
    let surviving = store.get("run-1").await.unwrap().unwrap();
    assert_eq!(surviving.state, SubagentRunState::Running);
    assert_eq!(surviving.finished_at, None);
    assert_eq!(store.list_by_chat("chat-1").await.unwrap().len(), 1);
    assert!(store.pending_chat_deletions().await.unwrap().is_empty());

    let mut comp = sample_snapshot();
    comp.revision = 2;
    comp.updated_at = 30;
    comp.finished_at = Some(30);
    store.upsert(comp.clone()).await.unwrap();
    assert_eq!(store.get("run-1").await.unwrap(), Some(comp));
}

// 66
/// ts: fresh verification releases a tombstone when completion installed but acknowledgement failed
#[tokio::test]
async fn fresh_verification_releases_tombstone_when_completion_installed_but_ack_failed() {
    let state = MemoryState::empty();
    let store = controlled_store(state.clone());
    store.upsert(sample_snapshot()).await.unwrap();
    store.delete_chat("chat-1").await.unwrap();

    state.lock().unwrap().next_write_failure = Some(NextWriteFailure::AfterInstall);
    assert!(
        store.complete_chat_deletion("chat-1").await.unwrap_err().0.contains("post-install acknowledgement failure")
    );
    assert_eq!(store.get("run-1").await.unwrap(), None);
    assert!(store.pending_chat_deletions().await.unwrap().is_empty());

    let mut replacement = sample_snapshot();
    replacement.run_id = "run-replacement".to_owned();
    replacement.child_id = "child-replacement".to_owned();
    store.upsert(replacement.clone()).await.unwrap();
    assert_eq!(store.get("run-replacement").await.unwrap(), Some(replacement));
}

// 67
/// ts: startup finishes a chat deletion journaled before the owning chat was removed
#[tokio::test]
async fn startup_finishes_chat_deletion_journaled_before_owning_chat_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let runs_dir = tmp.path().join("runs");
    let before = SubagentRunStoreV1::new(&runs_dir, SubagentRunStoreV1Options::default());
    let mut s = sample_snapshot();
    s.chat_id = "chat-restart-journal".to_owned();
    before.upsert(s).await.unwrap();
    before.delete_chat("chat-restart-journal").await.unwrap();
    before.close().await.unwrap();

    let after = SubagentRunStoreV1::new(&runs_dir, SubagentRunStoreV1Options::default());
    after.initialize().await.unwrap();
    assert_eq!(after.pending_chat_deletions().await.unwrap(), vec!["chat-restart-journal".to_owned()]);
    let removed = Arc::new(AtomicBool::new(false));
    let r2 = removed.clone();
    let reconciled = reconcile_pending_chat_deletions(&after, |cid| {
        let r2 = r2.clone();
        async move {
            assert_eq!(cid, "chat-restart-journal");
            r2.store(true, Ordering::Release);
            Ok(())
        }
    })
    .await
    .unwrap();
    assert!(removed.load(Ordering::Acquire));
    assert_eq!(reconciled, vec!["chat-restart-journal".to_owned()]);
    assert_eq!(after.get("run-1").await.unwrap(), None);
    assert!(after.pending_chat_deletions().await.unwrap().is_empty());
}

// 68
/// ts: upsert hydrates a durable deletion intent without requiring initialize
#[tokio::test]
async fn upsert_hydrates_durable_deletion_intent_without_requiring_initialize() {
    let contents = format!("{}\n", json!({ "version": 1, "runs": [], "pendingChatDeletions": ["chat-1"] }));
    let state = MemoryState::from_str(&contents);
    let store = controlled_store(state);
    assert!(store.upsert(sample_snapshot()).await.unwrap_err().0.contains("no longer available"));
    assert_eq!(store.pending_chat_deletions().await.unwrap(), vec!["chat-1".to_owned()]);
}
