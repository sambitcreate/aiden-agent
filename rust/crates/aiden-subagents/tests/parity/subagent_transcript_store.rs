//! port-of: main/services/subagents/subagent-transcript-store.test.ts

use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use aiden_subagents::run_store_core::{
    SubagentRunStoreError, SubagentRunStoreV1, SubagentRunStoreV1Options, reconcile_pending_chat_deletions,
};
use aiden_subagents::run_store_v2::{
    SubagentRunStoreDispatcher, SubagentRunStoreDispatcherOptions, SubagentRunStoreProjection,
    SubagentRunStoreSelection, SubagentRunStoreV2, SubagentRunStoreV2Options,
};
use aiden_subagents::transcript_store::{
    SUBAGENT_TRANSCRIPTS_DIRECTORY, StoreBackedTranscriptSink, SubagentTranscriptFinishStatus,
    SubagentTranscriptRecorder, SubagentTranscriptRecorderOptions, SubagentTranscriptStore,
    SubagentTranscriptStoreOptions,
};
use aiden_subagents::wire::{
    SubagentTranscriptEntry, SubagentTranscriptUpdateV1, SubagentTranscriptV1, accumulate_subagent_transcript_update,
    merge_subagent_transcript,
};

fn sample_tx(run_id: &str, text: &str) -> SubagentTranscriptV1 {
    SubagentTranscriptV1 {
        version: 1,
        run_id: run_id.to_owned(),
        revision: 2,
        trimmed: false,
        entries: vec![
            SubagentTranscriptEntry::Task { text: "Look.".to_owned(), previous_run_id: None },
            SubagentTranscriptEntry::Message {
                text: text.to_owned(),
                steps: Vec::new(),
                started_at: 1_000,
                finished_at: Some(2_000),
            },
        ],
    }
}

fn saved_files(root: &std::path::Path) -> Vec<String> {
    let base = root.join(SUBAGENT_TRANSCRIPTS_DIRECTORY);
    let mut found = Vec::new();
    if let Ok(chats) = std::fs::read_dir(&base) {
        for chat in chats.flatten() {
            let cname = chat.file_name().to_string_lossy().to_string();
            if let Ok(files) = std::fs::read_dir(chat.path()) {
                for f in files.flatten() {
                    found.push(format!("{cname}/{}", f.file_name().to_string_lossy()));
                }
            }
        }
    }
    found.sort();
    found
}

/// ts: a recorded helper run saves to disk and reloads exactly
#[tokio::test]
async fn a_recorded_helper_run_saves_to_disk_and_reloads_exactly() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(SubagentTranscriptStore::new(tmp.path(), SubagentTranscriptStoreOptions::default()));
    let published = Arc::new(Mutex::new(Vec::<SubagentTranscriptUpdateV1>::new()));
    let pub_c = Arc::clone(&published);
    let sink = Arc::new(StoreBackedTranscriptSink {
        store: Arc::clone(&store),
        chat_id: "chat-1".to_owned(),
        publish_cb: Some(Arc::new(move |upd, chat_id| {
            assert_eq!(chat_id, "chat-1");
            pub_c.lock().unwrap().push(upd);
        })),
    });
    let recorder = SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Find where the retry limit is read.",
        sink,
    ));
    recorder.message_started();
    recorder.text_delta("I will read the config files.");
    recorder.message_ended("I will read the config files.");
    recorder.tool_started("provider-a", "read_file", &serde_json::json!({ "path": "src/config.ts" }));
    recorder.tool_started("provider-b", "grep", &serde_json::json!({ "pattern": "retryLimit" }));
    recorder.tool_finished("provider-a", "completed", None);
    recorder.tool_finished("provider-b", "completed", None);
    recorder.message_started();
    recorder.text_delta("The limit is read in src/retry.ts.");
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;

    let reloaded = SubagentTranscriptStore::new(tmp.path(), SubagentTranscriptStoreOptions::default())
        .read("chat-1", "run-1")
        .await
        .unwrap()
        .expect("reloaded transcript");
    assert_eq!(reloaded.entries.len(), 3);
    if let SubagentTranscriptEntry::Message { text, .. } = &reloaded.entries[2] {
        assert_eq!(text, "The limit is read in src/retry.ts.");
    } else {
        panic!("expected message at index 2");
    }
    let mut live: Option<SubagentTranscriptUpdateV1> = None;
    for upd in published.lock().unwrap().iter() {
        live = Some(accumulate_subagent_transcript_update(live.as_ref(), upd.clone()));
    }
    assert_eq!(merge_subagent_transcript(None, live.as_ref()).transcript, Some(reloaded));
    let files = saved_files(tmp.path());
    assert_eq!(files.len(), 1);
    let mode = std::fs::metadata(tmp.path().join(SUBAGENT_TRANSCRIPTS_DIRECTORY).join(&files[0]))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

/// ts: a read never returns another chat's helper or a damaged file
#[tokio::test]
async fn a_read_never_returns_another_chats_helper_or_a_damaged_file() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SubagentTranscriptStore::new(tmp.path(), SubagentTranscriptStoreOptions::default());
    store.write("chat-1", &sample_tx("run-1", "Done.")).await.unwrap();
    assert_eq!(store.read("chat-1", "run-1").await.unwrap(), Some(sample_tx("run-1", "Done.")));
    assert_eq!(store.read("chat-2", "run-1").await.unwrap(), None);
    assert_eq!(store.read("chat-1", "run-2").await.unwrap(), None);
    assert_eq!(store.read("chat-1", "../run-1").await.unwrap(), None);

    let file = tmp.path().join(SUBAGENT_TRANSCRIPTS_DIRECTORY).join(&saved_files(tmp.path())[0]);
    std::fs::write(&file, "{not json").unwrap();
    assert_eq!(store.read("chat-1", "run-1").await.unwrap(), None);

    std::fs::write(&file, serde_json::to_vec(&sample_tx("run-9", "Done.")).unwrap()).unwrap();
    assert_eq!(store.read("chat-1", "run-1").await.unwrap(), None);
    assert!(store.write("chat-1", &sample_tx("../escape", "Done.")).await.is_err());
}

/// ts: each chat keeps a bounded number of helper conversations, newest first
#[tokio::test]
async fn each_chat_keeps_a_bounded_number_of_helper_conversations_newest_first() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SubagentTranscriptStore::new(
        tmp.path(),
        SubagentTranscriptStoreOptions { max_per_chat: 2, ..Default::default() },
    );
    for run_id in ["run-1", "run-2", "run-3"] {
        store.write("chat-1", &sample_tx(run_id, "Done.")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(store.read("chat-1", "run-1").await.unwrap(), None);
    assert!(store.read("chat-1", "run-2").await.unwrap().is_some());
    assert!(store.read("chat-1", "run-3").await.unwrap().is_some());
}

/// ts: a temporary file left by a crashed save is removed once it is stale
#[tokio::test]
async fn a_temporary_file_left_by_a_crashed_save_is_removed_once_it_is_stale() {
    let tmp = tempfile::tempdir().unwrap();
    let now_ms = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    let store = SubagentTranscriptStore::new(
        tmp.path(),
        SubagentTranscriptStoreOptions { now: Some(Arc::new(move || now_ms)), ..Default::default() },
    );
    store.write("chat-1", &sample_tx("run-1", "Done.")).await.unwrap();
    let chat_dir_name = saved_files(tmp.path())[0].split('/').next().unwrap().to_owned();
    let directory = tmp.path().join(SUBAGENT_TRANSCRIPTS_DIRECTORY).join(&chat_dir_name);
    let leftover = directory.join(".run-9.json.crashed.tmp");
    let recent = directory.join(".run-8.json.in-progress.tmp");
    std::fs::write(&leftover, "{").unwrap();
    std::fs::write(&recent, "{").unwrap();

    // Backdate leftover by 120 seconds using `touch -t` / filetime via `std::fs::File::set_modified`.
    let old_time = UNIX_EPOCH
        + Duration::from_millis(u64::try_from(aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())).unwrap())
        - Duration::from_secs(120);
    std::fs::OpenOptions::new().write(true).open(&leftover).unwrap().set_modified(old_time).unwrap();

    store.write("chat-1", &sample_tx("run-2", "Done.")).await.unwrap();
    assert!(!leftover.exists(), "the stale leftover is gone");
    assert!(recent.exists(), "a save that may still be running is left alone");
    assert!(store.read("chat-1", "run-1").await.unwrap().is_some());
    assert!(store.read("chat-1", "run-2").await.unwrap().is_some());
}

/// ts: deleting a chat removes its helper conversations and refuses late writes
#[tokio::test]
async fn deleting_a_chat_removes_its_helper_conversations_and_refuses_late_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SubagentTranscriptStore::new(tmp.path(), SubagentTranscriptStoreOptions::default());
    store.write("chat-1", &sample_tx("run-1", "Done.")).await.unwrap();
    store.write("chat-1", &sample_tx("run-2", "Done.")).await.unwrap();
    store.write("chat-2", &sample_tx("run-3", "Done.")).await.unwrap();
    store.delete_chat("chat-1").await.unwrap();
    assert_eq!(store.read("chat-1", "run-1").await.unwrap(), None);
    assert_eq!(store.read("chat-1", "run-2").await.unwrap(), None);
    assert!(store.read("chat-2", "run-3").await.unwrap().is_some());
    assert_eq!(saved_files(tmp.path()).len(), 1);

    store.write("chat-1", &sample_tx("run-1", "late")).await.unwrap();
    assert_eq!(store.read("chat-1", "run-1").await.unwrap(), None);
}

/// TS `tombstoneStore(tombstones, log)`: a V1 store double that only records the chat-deletion
/// marker and its completion.
struct TombstoneStore {
    tombstones: Arc<Mutex<Vec<String>>>,
    log: Arc<Mutex<Vec<String>>>,
}

type BoxFut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, SubagentRunStoreError>> + Send + 'a>>;

impl aiden_subagents::run_store_v2::SubagentRunStoreV1Backend for TombstoneStore {
    fn initialize(&self) -> BoxFut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn upsert(
        &self,
        snapshot: aiden_subagents::wire::SubagentRunSnapshotV1,
    ) -> BoxFut<'_, aiden_subagents::wire::SubagentRunSnapshotV1> {
        Box::pin(async move { Ok(snapshot) })
    }
    fn get<'a>(&'a self, _run_id: &'a str) -> BoxFut<'a, Option<aiden_subagents::wire::SubagentRunSnapshotV1>> {
        Box::pin(async { Ok(None) })
    }
    #[allow(clippy::type_complexity)]
    fn get_with_effect_activity<'a>(
        &'a self,
        _run_id: &'a str,
        _chat_id: &'a str,
    ) -> BoxFut<
        'a,
        Option<(aiden_subagents::wire::SubagentRunSnapshotV1, Vec<aiden_subagents::wire::SubagentEffectActivityV1>)>,
    > {
        Box::pin(async { Ok(None) })
    }
    fn list_by_chat<'a>(&'a self, _chat_id: &'a str) -> BoxFut<'a, Vec<aiden_subagents::wire::SubagentRunSnapshotV1>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn delete_chat<'a>(&'a self, chat_id: &'a str) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.log.lock().unwrap().push(format!("tombstone:{chat_id}"));
            let mut tombstones = self.tombstones.lock().unwrap();
            if !tombstones.iter().any(|t| t == chat_id) {
                tombstones.push(chat_id.to_owned());
            }
            Ok(())
        })
    }
    fn pending_chat_deletions(&self) -> BoxFut<'_, Vec<String>> {
        Box::pin(async { Ok(self.tombstones.lock().unwrap().clone()) })
    }
    fn complete_chat_deletion<'a>(&'a self, chat_id: &'a str) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.log.lock().unwrap().push(format!("clear:{chat_id}"));
            self.tombstones.lock().unwrap().retain(|t| t != chat_id);
            Ok(())
        })
    }
    fn flush(&self) -> BoxFut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn close(&self) -> BoxFut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn tombstone_dispatcher(
    tombstones: &Arc<Mutex<Vec<String>>>,
    log: &Arc<Mutex<Vec<String>>>,
    v2: &Arc<dyn aiden_subagents::run_store_v2::SubagentRunStoreV2Backend>,
    delete_chat_transcripts: aiden_subagents::run_store_v2::ChatDeleteHook,
) -> SubagentRunStoreDispatcher {
    SubagentRunStoreDispatcher::new(SubagentRunStoreDispatcherOptions {
        selection: SubagentRunStoreSelection::V1,
        projection: SubagentRunStoreProjection::Native,
        v1: Arc::new(TombstoneStore { tombstones: Arc::clone(tombstones), log: Arc::clone(log) }),
        v2: Arc::clone(v2),
        v2_concrete: None,
        prepare_v2: None,
        checkpoint_v1_mutation: None,
        delete_chat_transcripts: Some(delete_chat_transcripts),
        delete_chat_fork_overflows: None,
    })
}

/// ts: helper conversations are removed after a crash in the middle of a chat delete
#[tokio::test]
async fn helper_conversations_are_removed_after_a_crash_in_the_middle_of_a_chat_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let tombstones: Arc<Mutex<Vec<String>>> = Arc::default();
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    // TS passes `v2: {}`; the V1-selected dispatcher never touches it.
    let v2: Arc<dyn aiden_subagents::run_store_v2::SubagentRunStoreV2Backend> =
        Arc::new(SubagentRunStoreV2::new(tmp.path().join("v2-unused"), SubagentRunStoreV2Options::default()));

    // First process: the chat's deletion marker is written, then the process dies before its
    // helper conversations are removed.
    let before = SubagentTranscriptStore::new(tmp.path(), SubagentTranscriptStoreOptions::default());
    before.write("chat-1", &sample_tx("run-1", "1")).await.unwrap();
    before.write("chat-1", &sample_tx("run-2", "2")).await.unwrap();
    before.write("chat-2", &sample_tx("run-3", "3")).await.unwrap();
    let crashing = tombstone_dispatcher(
        &tombstones,
        &log,
        &v2,
        Arc::new(|_| Box::pin(async { Err(SubagentRunStoreError("process ended".to_owned())) })),
    );
    crashing.initialize().await.unwrap();
    crashing.delete_chat("chat-1").await.unwrap();
    assert_eq!(*tombstones.lock().unwrap(), vec!["chat-1".to_owned()]);
    assert_eq!(saved_files(tmp.path()).len(), 3, "the crash left the files behind");

    // Next start: a startup retry whose removal fails keeps the marker.
    let flaky = tombstone_dispatcher(
        &tombstones,
        &log,
        &v2,
        Arc::new(|_| Box::pin(async { Err(SubagentRunStoreError("disk busy".to_owned())) })),
    );
    flaky.initialize().await.unwrap();
    let error = reconcile_pending_chat_deletions(&flaky, |_| async { Ok(()) }).await.unwrap_err();
    assert!(error.0.contains("disk busy"), "{error:?}");
    assert_eq!(*tombstones.lock().unwrap(), vec!["chat-1".to_owned()]);

    // The start after that finishes the job with a fresh store.
    let after = Arc::new(SubagentTranscriptStore::new(tmp.path(), SubagentTranscriptStoreOptions::default()));
    let after_c = Arc::clone(&after);
    let recovered = tombstone_dispatcher(
        &tombstones,
        &log,
        &v2,
        Arc::new(move |chat_id| {
            let store = Arc::clone(&after_c);
            Box::pin(async move { store.delete_chat(&chat_id).await.map_err(SubagentRunStoreError) })
        }),
    );
    recovered.initialize().await.unwrap();
    reconcile_pending_chat_deletions(&recovered, |_| async { Ok(()) }).await.unwrap();
    assert!(tombstones.lock().unwrap().is_empty());
    assert_eq!(after.read("chat-1", "run-1").await.unwrap(), None);
    assert_eq!(after.read("chat-1", "run-2").await.unwrap(), None);
    assert!(after.read("chat-2", "run-3").await.unwrap().is_some(), "other chats are untouched");
    assert_eq!(*log.lock().unwrap(), vec!["tombstone:chat-1".to_owned(), "clear:chat-1".to_owned()]);
}

/// ts: a normal chat delete removes helper conversations straight away
#[tokio::test]
async fn a_normal_chat_delete_removes_helper_conversations_straight_away() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(SubagentTranscriptStore::new(tmp.path(), SubagentTranscriptStoreOptions::default()));
    store.write("chat-1", &sample_tx("run-1", "Done.")).await.unwrap();

    let v1: Arc<dyn aiden_subagents::run_store_v2::SubagentRunStoreV1Backend> =
        Arc::new(SubagentRunStoreV1::new(tmp.path().join("v1-runs"), SubagentRunStoreV1Options::default()));
    let v2: Arc<dyn aiden_subagents::run_store_v2::SubagentRunStoreV2Backend> =
        Arc::new(SubagentRunStoreV2::new(tmp.path().join("v2-runs"), SubagentRunStoreV2Options::default()));
    let tx_c = Arc::clone(&store);
    let dispatcher = SubagentRunStoreDispatcher::new(SubagentRunStoreDispatcherOptions {
        selection: SubagentRunStoreSelection::V1,
        projection: SubagentRunStoreProjection::Native,
        v1,
        v2,
        v2_concrete: None,
        prepare_v2: None,
        checkpoint_v1_mutation: None,
        delete_chat_transcripts: Some(Arc::new(move |chat_id| {
            let s = Arc::clone(&tx_c);
            Box::pin(async move { s.delete_chat(&chat_id).await.map_err(SubagentRunStoreError) })
        })),
        delete_chat_fork_overflows: None,
    });
    dispatcher.initialize().await.unwrap();
    dispatcher.delete_chat("chat-1").await.unwrap();
    assert!(saved_files(tmp.path()).is_empty());
    dispatcher.complete_chat_deletion("chat-1").await.unwrap();
    assert!(dispatcher.pending_chat_deletions().await.unwrap().is_empty());
}
