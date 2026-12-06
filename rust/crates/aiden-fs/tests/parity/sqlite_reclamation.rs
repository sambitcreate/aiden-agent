//! port-of: main/services/sqlite-reclamation.test.ts

use aiden_fs::sqlite::{initialize_sqlite_reclamation, reclaim_sqlite_pages};
use rusqlite::Connection;

fn pragma(database: &Connection, name: &str) -> i64 {
    database.query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, i64>(0)).unwrap()
}

/// ts: new stores reclaim a bounded number of deleted pages and retain live rows across reopen
#[test]
fn new_stores_reclaim_a_bounded_number_of_deleted_pages_and_retain_live_rows_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("store.sqlite");
    let database = Connection::open(&file).unwrap();
    initialize_sqlite_reclamation(&database).unwrap();
    assert_eq!(pragma(&database, "auto_vacuum"), 2);
    database.execute_batch("CREATE TABLE payload (id INTEGER PRIMARY KEY, bytes BLOB); BEGIN").unwrap();
    {
        let mut insert = database.prepare("INSERT INTO payload VALUES (?, zeroblob(8192))").unwrap();
        for id in 0..512 {
            insert.execute([id]).unwrap();
        }
    }
    database.execute_batch("COMMIT; DELETE FROM payload WHERE id > 0").unwrap();
    let before = std::fs::metadata(&file).unwrap().len();
    let free_before = pragma(&database, "freelist_count");
    reclaim_sqlite_pages(&database);
    let reclaimed = free_before - pragma(&database, "freelist_count");
    assert!(reclaimed > 0 && reclaimed <= 128, "reclaimed {reclaimed} pages");
    assert!(std::fs::metadata(&file).unwrap().len() < before, "returns pages to the filesystem");
    assert!(pragma(&database, "freelist_count") > 0, "large backlog is left for later passes");
    database.close().unwrap();
    let reopened = Connection::open(&file).unwrap();
    initialize_sqlite_reclamation(&reopened).unwrap();
    assert_eq!(pragma(&reopened, "auto_vacuum"), 2);
    let size: i64 = reopened.query_row("SELECT length(bytes) FROM payload WHERE id=0", [], |row| row.get(0)).unwrap();
    assert_eq!(size, 8192);
    let integrity: String = reopened.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
    assert_eq!(integrity, "ok");
}

/// ts: existing databases retain their format and contents without a full rewrite
#[test]
fn existing_databases_retain_their_format_and_contents_without_a_full_rewrite() {
    for mode in [0, 1] {
        let database = Connection::open_in_memory().unwrap();
        database
            .execute_batch(&format!(
                "PRAGMA auto_vacuum={mode}; CREATE TABLE payload (text TEXT); INSERT INTO payload VALUES ('keep')"
            ))
            .unwrap();
        initialize_sqlite_reclamation(&database).unwrap();
        reclaim_sqlite_pages(&database);
        assert_eq!(pragma(&database, "auto_vacuum"), mode);
        let text: String = database.query_row("SELECT text FROM payload", [], |row| row.get(0)).unwrap();
        assert_eq!(text, "keep");
    }
}

/// ts: a competing writer defers reclamation without changing committed rows
#[test]
fn a_competing_writer_defers_reclamation_without_changing_committed_rows() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("store.sqlite");
    let database = Connection::open(&file).unwrap();
    initialize_sqlite_reclamation(&database).unwrap();
    database.execute_batch("CREATE TABLE payload (text TEXT); INSERT INTO payload VALUES ('keep')").unwrap();
    let blocker = Connection::open(&file).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    reclaim_sqlite_pages(&database);
    let text: String = database.query_row("SELECT text FROM payload", [], |row| row.get(0)).unwrap();
    assert_eq!(text, "keep");
    blocker.execute_batch("ROLLBACK").unwrap();
    database.execute_batch("INSERT INTO payload VALUES ('still writable')").unwrap();
    let count: i64 = database.query_row("SELECT count(*) FROM payload", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 2);
}
