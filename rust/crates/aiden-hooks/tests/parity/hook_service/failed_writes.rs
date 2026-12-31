//! What the hook service does when its approvals file can't be written.

use std::fs;
use std::path::Path;

use aiden_hooks::{HookScope, HookStatus};
use serde_json::json;

use super::fixture::Fixture;
use super::prop_input;

/// Rust only: main keeps the new state in memory when the write fails (`hook-trust-store.ts:159-162`).
#[tokio::test]
async fn a_pause_or_switch_that_cannot_be_stored_stays_as_it_was() {
    let f = Fixture::new();
    let service = f.create(None, None).await;
    let hook = service
        .save_hook(prop_input(HookScope::Global, "Stop", json!({ "type": "command", "command": "./check.sh" })))
        .await
        .expect("save")
        .expect("the hook");
    // A folder where the file belongs takes no write.
    let file = Path::new(&f.root).join("hooks-trust.json");
    fs::remove_file(&file).expect("the stored approvals");
    fs::create_dir_all(file.join("in the way")).expect("folder");
    assert!(service.set_paused(true).await.is_err());
    assert!(service.set_enabled(&hook.id, false).await.is_err());
    let list = service.list_hooks(None).await.expect("list");
    assert!(!list.paused);
    assert_eq!(list.hooks[0].status, HookStatus::Active);
}
