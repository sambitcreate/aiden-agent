//! Pager-memory helpers for `SqliteDurableStorage`.

use super::{DurableError, SqliteDurableStorage, map_sqlite_err};

impl SqliteDurableStorage {
    /// Reclaim free pages via `PRAGMA incremental_vacuum`.
    pub fn reclaim_pages(&self) -> Result<(), DurableError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute_batch("PRAGMA incremental_vacuum;").map_err(map_sqlite_err)
    }

    /// Release cached SQLite pager memory (`PRAGMA shrink_memory`).
    pub fn shrink_memory(&self) {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        aiden_fs::sqlite::shrink_sqlite_memory(&conn);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DurableAgentConfig, EntryScanOrder, SqliteDurableStorage};

    #[test]
    fn durable_sqlite_storage_applies_memory_caps_and_shrinks_safely() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("session.sqlite");
        let storage = SqliteDurableStorage::open_file(&file).unwrap();
        {
            let conn = storage.conn.lock().unwrap();
            let mmap: i64 = conn.query_row("PRAGMA mmap_size", [], |r| r.get(0)).unwrap();
            let cache: i64 = conn.query_row("PRAGMA cache_size", [], |r| r.get(0)).unwrap();
            assert_eq!(mmap, 0);
            assert_eq!(cache, aiden_fs::sqlite::SQLITE_CACHE_SIZE_KIB);
        }
        storage.ensure_conversation("conv-1", &DurableAgentConfig::default()).unwrap();
        storage.shrink_memory();
        let page = storage.scan_entries("conv-1", EntryScanOrder::Ascending, 10, None).unwrap();
        assert!(page.items.is_empty());
    }
}
