//! port-of: main/services/subagents/subagent-run-store-production.test.ts
//! Parity tests for `main/services/subagents/subagent-run-store-production.test.ts`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_subagents::run_store_io::{
    BoxStorageFuture, SubagentRunStoreReadResult, SubagentRunStoreStorage, SubagentRunStoreStorageError,
};
use aiden_subagents::run_store_v2::{
    ProductionSubagentRunStoreOptions, SubagentRunStoreSelection, create_production_subagent_run_store,
    production_subagent_run_store_selection,
};

#[derive(Default)]
struct MemoryFile {
    contents: Option<Vec<u8>>,
    generation: String,
    counter: u64,
}

type FileMap = Arc<Mutex<HashMap<PathBuf, Arc<Mutex<MemoryFile>>>>>;

struct MemStorage {
    file: Arc<Mutex<MemoryFile>>,
    generation_fields: usize,
}

impl SubagentRunStoreStorage for MemStorage {
    fn cleanup(&self) -> BoxStorageFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }

    fn read(&self) -> BoxStorageFuture<'_, SubagentRunStoreReadResult> {
        Box::pin(async {
            let f = self.file.lock().unwrap();
            match &f.contents {
                None => Ok(SubagentRunStoreReadResult::Missing),
                Some(bytes) => {
                    Ok(SubagentRunStoreReadResult::Data { contents: bytes.clone(), generation: f.generation.clone() })
                }
            }
        })
    }

    fn write<'a>(&'a self, expected: &'a str, contents: &'a str) -> BoxStorageFuture<'a, String> {
        Box::pin(async move {
            let mut f = self.file.lock().unwrap();
            if expected != f.generation {
                return Err(SubagentRunStoreStorageError::io("destination changed"));
            }
            f.counter += 1;
            let hex = format!("{:x}", f.counter);
            f.generation = vec![hex.as_str(); self.generation_fields].join("-");
            f.contents = Some(contents.as_bytes().to_vec());
            Ok(f.generation.clone())
        })
    }

    fn sync_directory(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn close(&self) -> BoxStorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn memory_factory(
    files: FileMap,
    generation_fields: usize,
) -> Arc<dyn Fn(PathBuf) -> Arc<dyn SubagentRunStoreStorage> + Send + Sync> {
    Arc::new(move |dir: PathBuf| {
        let mut map = files.lock().unwrap();
        let entry = map
            .entry(dir)
            .or_insert_with(|| {
                Arc::new(Mutex::new(MemoryFile { contents: None, generation: "missing".to_owned(), counter: 0 }))
            })
            .clone();
        Arc::new(MemStorage { file: entry, generation_fields })
    })
}

/// ts: production V2 switch is effective and either rollback switch selects only V1
#[test]
fn production_v2_switch_is_effective_and_either_rollback_switch_selects_only_v1() {
    assert_eq!(production_subagent_run_store_selection(&HashMap::new()), SubagentRunStoreSelection::V2);
    assert_eq!(
        production_subagent_run_store_selection(&HashMap::from([(
            "AIDEN_SUBAGENTS_V2_ENABLED".to_owned(),
            " 0 ".to_owned()
        )])),
        SubagentRunStoreSelection::V1
    );
    assert_eq!(
        production_subagent_run_store_selection(&HashMap::from([
            ("AIDEN_SUBAGENTS_ENABLED".to_owned(), "0".to_owned()),
            ("AIDEN_SUBAGENTS_V2_ENABLED".to_owned(), "1".to_owned()),
        ])),
        SubagentRunStoreSelection::V1
    );
}

/// ts: production V1 rollback initializes no V2 evidence
#[tokio::test]
async fn production_v1_rollback_initializes_no_v2_evidence() {
    let files: FileMap = Arc::new(Mutex::new(HashMap::new()));
    let store = create_production_subagent_run_store(ProductionSubagentRunStoreOptions {
        environment: HashMap::from([("AIDEN_SUBAGENTS_V2_ENABLED".to_owned(), "0".to_owned())]),
        user_data_directory: PathBuf::from("/private/aiden-user-data"),
        storage_factory: Some(memory_factory(Arc::clone(&files), 9)),
        now: Some(Arc::new(|| 100)),
        delete_chat_transcripts: None,
        delete_chat_fork_overflows: None,
    })
    .unwrap();

    store.initialize().await.unwrap();
    assert_eq!(store.selection(), SubagentRunStoreSelection::V1);
    let map = files.lock().unwrap();
    assert!(map.contains_key(&PathBuf::from("/private/aiden-user-data/subagent-runs")));
    assert!(!map.contains_key(&PathBuf::from("/private/aiden-user-data/subagent-runs-v2")));
}

/// ts: production V2 startup migrates once and never falls back after canonical corruption
#[tokio::test]
async fn production_v2_startup_migrates_once_and_never_falls_back_after_canonical_corruption() {
    let files: FileMap = Arc::new(Mutex::new(HashMap::new()));
    let store = create_production_subagent_run_store(ProductionSubagentRunStoreOptions {
        environment: HashMap::new(),
        user_data_directory: PathBuf::from("/private/aiden-user-data"),
        storage_factory: Some(memory_factory(Arc::clone(&files), 9)),
        now: Some(Arc::new(|| 100)),
        delete_chat_transcripts: None,
        delete_chat_fork_overflows: None,
    })
    .unwrap();

    store.initialize().await.unwrap();
    assert_eq!(store.selection(), SubagentRunStoreSelection::V2);
    let v2_entry =
        files.lock().unwrap().get(&PathBuf::from("/private/aiden-user-data/subagent-runs-v2")).unwrap().clone();
    let raw = String::from_utf8(v2_entry.lock().unwrap().contents.clone().unwrap()).unwrap();
    assert!(raw.contains(r#""status": "committed""#));

    v2_entry.lock().unwrap().contents = Some(b"{corrupt".to_vec());
    let err = store.get("run-any").await.unwrap_err();
    assert!(err.0.contains("unreadable evidence"));
}

/// ts: production deletion advances and reloads the ${generationFields}-field native checkpoint
#[tokio::test]
async fn production_deletion_advances_and_reloads_7_and_9_field_native_checkpoints() {
    for fields in [7usize, 9usize] {
        let files: FileMap = Arc::new(Mutex::new(HashMap::new()));
        let make = || {
            create_production_subagent_run_store(ProductionSubagentRunStoreOptions {
                environment: HashMap::new(),
                user_data_directory: PathBuf::from("/private/aiden-user-data"),
                storage_factory: Some(memory_factory(Arc::clone(&files), fields)),
                now: Some(Arc::new(|| 100)),
                delete_chat_transcripts: None,
                delete_chat_fork_overflows: None,
            })
            .unwrap()
        };
        let store = make();
        store.initialize().await.unwrap();
        store.delete_chat("legacy-empty").await.unwrap();
        assert_eq!(store.pending_chat_deletions().await.unwrap(), vec!["legacy-empty".to_owned()]);

        let restarted = make();
        restarted.initialize().await.unwrap();
        assert_eq!(restarted.pending_chat_deletions().await.unwrap(), vec!["legacy-empty".to_owned()]);
        restarted.complete_chat_deletion("legacy-empty").await.unwrap();

        let after = make();
        after.initialize().await.unwrap();
        assert!(after.pending_chat_deletions().await.unwrap().is_empty());
    }
}
