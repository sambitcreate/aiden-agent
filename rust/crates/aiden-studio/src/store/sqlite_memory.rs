//! Store memory and close helpers for `StudioAssetStore`.

use aiden_fs::sqlite::{reclaim_sqlite_pages, shrink_sqlite_memory};

use super::StudioAssetStore;

impl StudioAssetStore {
    /// Release cached SQLite pager memory (`PRAGMA shrink_memory`) if the store is currently open.
    pub fn shrink_memory(&self) {
        let db = self.lock_lifecycle().db.clone();
        if let Some(db) = db {
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            shrink_sqlite_memory(&conn);
        }
    }

    /// Close the store. New operations fail with `unavailable` immediately; any in-flight
    /// blob write drains before the SQLite handle is closed.
    pub fn close(&self) {
        loop {
            let opening = { self.lock_lifecycle().opening.clone() };
            if let Some(flight) = opening {
                drop(flight.wait());
                continue;
            }
            break;
        }

        let (db, gc_timer) = {
            let mut state = self.lock_lifecycle();
            state.failed = false;
            (state.db.take(), state.gc_timer.take())
        };
        let Some(db) = db else {
            return;
        };
        if let Some(handle) = gc_timer {
            self.inner.options.timers.clear_interval(handle);
        }
        self.inner.thumbnail_failures.lock().unwrap_or_else(|p| p.into_inner()).clear();

        // Drain any in-flight put / GC / sweep before reclaiming and closing the database handle.
        let _drain = self.lock_blob_writes();
        {
            let conn = db.lock().unwrap_or_else(|p| p.into_inner());
            reclaim_sqlite_pages(&conn);
        }
        drop(db);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::{StudioAssetStore, StudioAssetStoreOptions};
    use crate::thumbnailer::NativeStudioThumbnailer;

    #[test]
    fn studio_store_applies_memory_caps_and_shrinks_safely() {
        let dir = tempfile::Builder::new().prefix("aiden-studio-memcaps-").tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let store = StudioAssetStore::new(StudioAssetStoreOptions::new(
            move || root.clone(),
            Arc::new(NativeStudioThumbnailer),
        ));
        store.shrink_memory();
        store.initialize().unwrap();
        {
            let db = store.lock_lifecycle().db.clone().unwrap();
            let conn = db.lock().unwrap();
            let mmap: i64 = conn.query_row("PRAGMA mmap_size", [], |r| r.get(0)).unwrap();
            let cache: i64 = conn.query_row("PRAGMA cache_size", [], |r| r.get(0)).unwrap();
            assert_eq!(mmap, 0);
            assert_eq!(cache, aiden_fs::sqlite::SQLITE_CACHE_SIZE_KIB);
        }
        store.shrink_memory();
        assert_eq!(store.usage().unwrap().assets, 0);
        store.close();
        store.shrink_memory();
    }
}
