//! port-of: main/services/sqlite-reclamation.test.ts

//! SQLite maintenance (`main/services/sqlite-reclamation.ts`).
//!
//! Reclaim deleted pages incrementally so a long-lived memory database does not keep its high-water
//! mark forever, without a blocking full `VACUUM`. Existing stores keep their file format.

use rusqlite::Connection;

/// Bounded per-connection SQLite page cache ceiling in KiB (`PRAGMA cache_size = -512`).
pub const SQLITE_CACHE_SIZE_KIB: i64 = -512;

/// Cap per-connection SQLite virtual and page-cache memory: disable `mmap` (`PRAGMA mmap_size = 0`)
/// and bound the page cache to 512 KiB (`PRAGMA cache_size = -512`).
///
/// Both PRAGMAs are connection-local, safe on read-write and read-only handles, and preserve the
/// on-disk file format.
pub fn apply_sqlite_memory_caps(database: &Connection) -> rusqlite::Result<()> {
    database.execute_batch("PRAGMA mmap_size = 0; PRAGMA cache_size = -512;")
}

/// Ask SQLite to release unused cached heap memory on this connection (`PRAGMA shrink_memory`).
///
/// Housekeeping never fails a committed write or blocks close.
pub fn shrink_sqlite_memory(database: &Connection) {
    drop(database.execute_batch("PRAGMA shrink_memory"));
}

/// Configure a database before creating any tables.
pub fn initialize_sqlite_reclamation(database: &Connection) -> rusqlite::Result<()> {
    let mut statement = database.prepare("SELECT 1 FROM sqlite_schema LIMIT 1")?;
    let has_any = statement.exists([])?;
    drop(statement);
    if !has_any {
        database.execute_batch("PRAGMA auto_vacuum=INCREMENTAL")?;
    }
    Ok(())
}

/// At most 128 free pages per lifecycle pass, outside application transactions. A busy connection
/// can try again on its next open/close; housekeeping never fails a committed write.
pub fn reclaim_sqlite_pages(database: &Connection) {
    // Housekeeping cannot fail a committed write or prevent closing a handle.
    drop(database.execute_batch("PRAGMA incremental_vacuum(128)"));
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::{SQLITE_CACHE_SIZE_KIB, apply_sqlite_memory_caps, shrink_sqlite_memory};

    fn pragma(database: &Connection, name: &str) -> i64 {
        database.query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, i64>(0)).unwrap()
    }

    #[test]
    fn memory_caps_set_mmap_zero_and_bounded_cache_without_blocking_writers() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("caps.sqlite");
        let db = Connection::open(&file).unwrap();
        apply_sqlite_memory_caps(&db).unwrap();
        assert_eq!(pragma(&db, "mmap_size"), 0);
        assert_eq!(pragma(&db, "cache_size"), SQLITE_CACHE_SIZE_KIB);

        db.execute_batch("CREATE TABLE items (id INTEGER PRIMARY KEY, body TEXT); INSERT INTO items VALUES (1, 'ok');")
            .unwrap();

        let blocker = Connection::open(&file).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();

        let reader = Connection::open(&file).unwrap();
        apply_sqlite_memory_caps(&reader).unwrap();
        assert_eq!(pragma(&reader, "mmap_size"), 0);
        assert_eq!(pragma(&reader, "cache_size"), SQLITE_CACHE_SIZE_KIB);
        shrink_sqlite_memory(&reader);
        let body: String = reader.query_row("SELECT body FROM items WHERE id = 1", [], |r| r.get(0)).unwrap();
        assert_eq!(body, "ok");

        blocker.execute_batch("ROLLBACK").unwrap();
        shrink_sqlite_memory(&db);
        let count: i64 = db.query_row("SELECT count(*) FROM items", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn memory_caps_and_shrink_work_on_in_memory_databases() {
        use rusqlite::OptionalExtension as _;

        let db = Connection::open_in_memory().unwrap();
        apply_sqlite_memory_caps(&db).unwrap();
        // In-memory SQLite databases have no backing file to mmap, so `PRAGMA mmap_size`
        // returns either no rows or 0.
        let mmap: Option<i64> = db.query_row("PRAGMA mmap_size", [], |row| row.get(0)).optional().unwrap();
        assert!(matches!(mmap, None | Some(0)), "unexpected mmap_size on :memory: db: {mmap:?}");
        assert_eq!(pragma(&db, "cache_size"), SQLITE_CACHE_SIZE_KIB);
        db.execute_batch("CREATE TABLE t (x BLOB); INSERT INTO t VALUES (zeroblob(65536));").unwrap();
        shrink_sqlite_memory(&db);
        let len: i64 = db.query_row("SELECT length(x) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(len, 65536);
    }
}
