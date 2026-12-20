use std::sync::Arc;

use aiden_core::FakeClock;

use super::{MemoryFactInput, MemoryScope, MemoryStore};
use crate::store::MemoryProvenance;

#[test]
fn memory_store_applies_memory_caps_and_idle_shrink_without_creating_db() {
    let temp = tempfile::tempdir().unwrap();
    let store = MemoryStore::new(temp.path(), Arc::new(FakeClock::new(1_000)));
    // Idle shrink before first open must be a no-op and never create the database file.
    store.shrink_memory();
    assert!(!store.file().exists());

    let scope = MemoryScope::workspace("ws");
    store
        .put(MemoryFactInput {
            id: Some("f1".into()),
            scope: scope.clone(),
            text: "Prefer strict memory caps.".into(),
            provenance: MemoryProvenance::UserEdit { source_id: "settings".into() },
            confidence: None,
            expires_at: None,
            supersedes_id: None,
            always_on: false,
        })
        .unwrap();
    {
        let guard = store.connection.lock().unwrap();
        let conn = guard.as_ref().unwrap();
        let mmap: i64 = conn.query_row("PRAGMA mmap_size", [], |r| r.get(0)).unwrap();
        let cache: i64 = conn.query_row("PRAGMA cache_size", [], |r| r.get(0)).unwrap();
        assert_eq!(mmap, 0);
        assert_eq!(cache, aiden_fs::sqlite::SQLITE_CACHE_SIZE_KIB);
    }
    store.shrink_memory();
    assert_eq!(store.list(&scope).unwrap().len(), 1);
    store.close();
    store.shrink_memory();
}
