//! port-of: main/services/telegram/telegram-thread-store.test.ts

use std::collections::HashSet;
use std::fs;

use aiden_telegram::thread_store::{TelegramThreadStore, TelegramThreadTarget};
use serde_json::Value;
use tempfile::TempDir;

/// ts: thread targets persist, reconcile by workspace, and stay profile-scoped
#[test]
fn thread_targets_persist_reconcile_by_workspace_and_stay_profile_scoped() {
    let dir = TempDir::new().unwrap();
    let store = TelegramThreadStore::new(dir.path().to_path_buf(), "work");
    store
        .upsert(TelegramThreadTarget {
            thread_id: 10,
            chat_id: 7,
            name: "One".into(),
            workspace_id: Some("one".into()),
            created_at: 1,
        })
        .unwrap();
    store
        .upsert(TelegramThreadTarget {
            thread_id: 11,
            chat_id: 7,
            name: "Two".into(),
            workspace_id: Some("two".into()),
            created_at: 2,
        })
        .unwrap();

    assert_eq!(store.find(10).unwrap().and_then(|t| t.workspace_id), Some("one".to_owned()));

    let keep = HashSet::from(["two".to_owned()]);
    store.retain_workspaces(&keep, 7).unwrap();

    let remaining: Vec<Option<String>> = store.list().unwrap().into_iter().map(|t| t.workspace_id).collect();
    assert_eq!(remaining, vec![Some("two".to_owned())]);

    let disk_raw = fs::read_to_string(dir.path().join("telegram-threads-work.json")).unwrap();
    let disk: Value = serde_json::from_str(&disk_raw).unwrap();
    assert_eq!(disk["targets"][0]["threadId"], 11);

    store.clear().unwrap();
    assert!(store.list().unwrap().is_empty());
}
