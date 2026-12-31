//! `memory-v1.sqlite` between this app and Electron after v0.74, which keeps the document index
//! through a queue (`main/services/memory-store.ts`, `memory-fts-indexer-worker.ts` at 2edd2fadf5).
//! Electron's side runs its own SQL. Every test ends with Electron opening the file, emptying its
//! queue and SQLite comparing the whole index with the documents.
//!
//! port-of: main/services/memory-store.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_core::FakeClock;
use aiden_memory::{MEMORY_DATABASE_FILENAME, MemoryMetadataInput, MemoryScope, MemoryStore};
use pretty_assertions::assert_eq;
use rusqlite::{Connection, params};

const ELECTRON_SCHEMA: &str = include_str!("electron-memory-schema.sql");
/// What Electron 0.74 runs, and older builds of this app ran, on a file with a queue as well.
const V0_74_SCHEMA: &str = include_str!("memory-schema.sql");
/// `DEFAULT_BATCH_LIMIT`.
const BATCH: i64 = 64;

fn scope() -> MemoryScope {
    MemoryScope::workspace("ws")
}

fn store(root: &Path) -> MemoryStore {
    MemoryStore::new(root, Arc::new(FakeClock::new(10_000)))
}

fn documents(chat: &str, count: usize) -> Vec<MemoryMetadataInput> {
    (0..count)
        .map(|index| MemoryMetadataInput {
            id: format!("{chat}-{index}"),
            kind: "transcript".to_owned(),
            text: format!("Word{chat} release note {index}"),
            chat_id: chat.to_owned(),
            source_id: format!("message-{index}"),
            created_at: Some(1_000),
        })
        .collect()
}

/// How many of a chat's documents a search finds (at most 8).
fn found(store: &MemoryStore, chat: &str) -> usize {
    store.recall(&scope(), &format!("Word{chat}"), 8).unwrap().len()
}

/// A running Electron: its connection, with the schema it applied on opening.
struct Electron(Connection);

impl Electron {
    fn opens(root: &Path) -> Self {
        let db = Connection::open(root.join(MEMORY_DATABASE_FILENAME)).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        db.execute_batch(ELECTRON_SCHEMA).unwrap();
        Self(db)
    }

    /// `replaceChatMetadata`'s own INSERT.
    fn adds(&self, chat: &str, count: usize) {
        self.0.execute_batch("BEGIN IMMEDIATE").unwrap();
        for document in documents(chat, count) {
            self.0
                .execute(
                    "INSERT INTO memory_documents (
                       id, scope_kind, scope_id, kind, normalized_text, source_chat_id, source_id, updated_at
                     ) VALUES (?, 'workspace', 'ws', 'transcript', ?, ?, ?, ?)",
                    params![document.id, document.text, chat, document.source_id, document.created_at],
                )
                .unwrap();
        }
        self.0.execute_batch("COMMIT").unwrap();
    }

    fn deletes(&self, chat: &str) {
        self.0.execute("DELETE FROM memory_documents WHERE source_chat_id = ?", [chat]).unwrap();
    }

    /// `drainOneBatch` until nothing is left.
    fn drains(&self) -> rusqlite::Result<()> {
        while self.queued() > 0 {
            self.0.execute_batch("BEGIN IMMEDIATE")?;
            let batch = self.drain_batch();
            self.0.execute_batch(if batch.is_ok() { "COMMIT" } else { "ROLLBACK" })?;
            batch?;
        }
        Ok(())
    }

    fn drain_batch(&self) -> rusqlite::Result<()> {
        let rows: Vec<(i64, String, i64, String)> = self
            .0
            .prepare(
                "SELECT seq, op, doc_rowid, normalized_text FROM memory_documents_fts_queue ORDER BY seq ASC LIMIT ?",
            )?
            .query_map([BATCH], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<Result<_, _>>()?;
        for (seq, op, rowid, text) in rows {
            let index = if op == "delete" {
                "INSERT INTO memory_documents_fts(memory_documents_fts, rowid, normalized_text) VALUES ('delete', ?, ?)"
            } else {
                "INSERT INTO memory_documents_fts(rowid, normalized_text) VALUES (?, ?)"
            };
            self.0.execute(index, params![rowid, text])?;
            self.0.execute("DELETE FROM memory_documents_fts_queue WHERE seq <= ?", [seq])?;
        }
        Ok(())
    }

    fn queued(&self) -> i64 {
        self.0.query_row("SELECT count(*) FROM memory_documents_fts_queue", [], |row| row.get(0)).unwrap()
    }

    /// `replaceChatMetadata` drops its cached rows when this number has moved.
    fn sequence(&self) -> i64 {
        let sql = "SELECT coalesce(max(seq), 0) FROM sqlite_sequence WHERE name = 'memory_documents_fts_queue'";
        self.0.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    fn triggers(&self) -> BTreeSet<String> {
        let sql = "SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'memory_documents'";
        self.0.prepare(sql).unwrap().query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
    }

    /// Every document is in the index once, with its own words, and nothing else is.
    fn index_is_sound(&self) {
        self.0
            .execute("INSERT INTO memory_documents_fts(memory_documents_fts, rank) VALUES ('integrity-check', 1)", [])
            .expect("the index matches the documents");
    }
}

/// The end of every test.
fn electron_goes_on(root: &Path) {
    let electron = Electron::opens(root);
    electron.drains().expect("Electron works through its queue");
    electron.index_is_sound();
    electron.adds("later", 3);
    electron.drains().expect("Electron indexes what comes next");
    electron.index_is_sound();
}

fn direct_triggers() -> BTreeSet<String> {
    BTreeSet::from(["memory_documents_ad".to_owned(), "memory_documents_ai".to_owned()])
}

/// ts: deferred FTS5 worker indexes queued document inserts, updates, and deletes with clean FTS5 integrity
#[test]
fn a_chat_added_and_a_small_one_deleted_here_leave_electrons_index_sound() {
    let dir = tempfile::tempdir().unwrap();
    let electron = Electron::opens(dir.path());
    electron.adds("big", 200);
    electron.adds("small", 4);
    electron.drains().unwrap();
    drop(electron);

    let store = store(dir.path());
    store.replace_chat_metadata(&scope(), "new", &documents("new", 5)).unwrap();
    store.delete_source_chat("small", None).unwrap();
    assert_eq!((found(&store, "big"), found(&store, "new"), found(&store, "small")), (8, 5, 0));
    store.close();
    electron_goes_on(dir.path());
}

#[test]
fn deleting_the_largest_chat_here_does_not_stop_electrons_indexer() {
    let dir = tempfile::tempdir().unwrap();
    let electron = Electron::opens(dir.path());
    electron.adds("big", 900);
    electron.adds("small", 20);
    electron.drains().unwrap();
    drop(electron);

    let store = store(dir.path());
    store.delete_source_chat("big", None).unwrap();
    assert_eq!((found(&store, "big"), found(&store, "small")), (0, 8));
    store.close();
    electron_goes_on(dir.path());
}

/// ts: reopening after an unclean shutdown resumes draining pending FTS5 queue rows
#[test]
fn text_electron_had_not_indexed_yet_is_found_here_and_its_chat_can_be_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let electron = Electron::opens(dir.path());
    electron.adds("indexed", 50);
    electron.drains().unwrap();
    electron.adds("waiting", 700);
    electron.adds("kept", 10);
    electron.deletes("indexed");
    assert!(electron.queued() > 0);
    drop(electron);

    let store = store(dir.path());
    assert_eq!((found(&store, "waiting"), found(&store, "kept"), found(&store, "indexed")), (8, 8, 0));
    store.delete_source_chat("waiting", None).unwrap();
    assert_eq!((found(&store, "waiting"), found(&store, "kept")), (0, 8));
    let db = Connection::open(dir.path().join(MEMORY_DATABASE_FILENAME)).unwrap();
    let left: i64 = db.query_row("SELECT count(*) FROM memory_documents_fts_queue", [], |row| row.get(0)).unwrap();
    assert_eq!(left, 0, "the text of a deleted chat does not stay in the queue");
    store.close();
    electron_goes_on(dir.path());
}

/// An older build of this app put v0.74's triggers back beside Electron's, so each change was
/// indexed twice.
#[test]
fn an_index_damaged_by_both_sets_of_triggers_is_repaired() {
    for drained in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let electron = Electron::opens(dir.path());
        electron.adds("before", 100);
        electron.drains().unwrap();
        electron.0.execute_batch(V0_74_SCHEMA).unwrap();
        electron.adds("twice", 100);
        electron.deletes("before");
        if drained {
            // The damage may stop the queue for good, or go unnoticed.
            drop(electron.drains());
        }
        drop(electron);

        let store = store(dir.path());
        assert_eq!((found(&store, "twice"), found(&store, "before")), (8, 0));
        store.delete_source_chat("twice", None).unwrap();
        store.close();
        electron_goes_on(dir.path());
    }
}

/// ts: concurrent desktop and CLI writes with background FTS5 indexing complete without SQLITE_BUSY and drain cleanly on close
/// Electron, or the npm server, starts while this app has the file open: its next document change
/// here takes the index back, whichever kind of change it is and however late Electron comes.
#[test]
fn electron_opening_the_file_meanwhile_does_not_damage_the_index() {
    type Change = fn(&MemoryStore);
    let changes: [(&str, Change); 5] = [
        ("index", |store| {
            store.replace_chat_metadata(&scope(), "new", &documents("new", 5)).unwrap();
        }),
        ("replace", |store| {
            store.replace_chat_metadata(&scope(), "theirs", &documents("theirs", 2)).unwrap();
        }),
        ("delete chat", |store| {
            store.delete_source_chat("ours", None).unwrap();
        }),
        ("delete index", |store| store.delete_source_chat_documents("ours").unwrap()),
        ("delete scope", |store| {
            store.delete_scope(&scope()).unwrap();
        }),
    ];
    for (name, change) in changes {
        let dir = tempfile::tempdir().unwrap();
        let electron: Arc<Mutex<Option<Electron>>> = Arc::default();
        let armed = Arc::new(Mutex::new(false));
        let store = store(dir.path()).with_write_lock_observer({
            let (electron, armed, root) = (electron.clone(), armed.clone(), dir.path().to_path_buf());
            Arc::new(move || {
                if std::mem::take(&mut *armed.lock().unwrap()) {
                    let opened = Electron::opens(&root);
                    opened.adds("theirs", 40);
                    *electron.lock().unwrap() = Some(opened);
                }
            })
        });
        store.replace_chat_metadata(&scope(), "ours", &documents("ours", 60)).unwrap();
        // The last moment before the change holds the write lock.
        *armed.lock().unwrap() = true;
        change(&store);

        let electron = electron.lock().unwrap().take().expect("Electron opened the file");
        assert_eq!(electron.triggers(), direct_triggers(), "{name}");
        assert_eq!(electron.queued(), 0, "{name}");
        electron.index_is_sound();
        // Both go on.
        electron.adds("more", 30);
        electron.deletes("theirs");
        store.replace_chat_metadata(&scope(), "last", &documents("last", 5)).unwrap();
        electron.drains().unwrap();
        electron.index_is_sound();
        assert_eq!((found(&store, "more"), found(&store, "last"), found(&store, "theirs")), (8, 5, 0), "{name}");
        drop(electron);
        store.close();
        electron_goes_on(dir.path());
    }
}

/// This app starts while Electron runs. Electron keeps a copy of each chat's indexed rows and
/// reads them again only when its queue has counted on, so changes made here count there too.
#[test]
fn a_running_electron_goes_on_and_notices_what_changes_here() {
    let dir = tempfile::tempdir().unwrap();
    let electron = Electron::opens(dir.path());
    electron.adds("theirs", 80);

    let store = store(dir.path());
    assert_eq!(found(&store, "theirs"), 8);
    electron.adds("next", 20);
    assert_eq!(found(&store, "next"), 8, "Electron's writes reach the index at once");

    let before = electron.sequence();
    store.replace_chat_metadata(&scope(), "ours", &documents("ours", 5)).unwrap();
    let indexed = electron.sequence();
    store.replace_chat_metadata(&scope(), "ours", &documents("ours", 5)).unwrap();
    assert_eq!(electron.sequence(), indexed, "nothing changed the second time");
    store.delete_source_chat("next", None).unwrap();
    assert!(before < indexed && indexed < electron.sequence());

    electron.deletes("theirs");
    electron.drains().unwrap();
    electron.index_is_sound();
    drop(electron);
    store.close();
    electron_goes_on(dir.path());
}

#[test]
fn two_programs_of_this_app_can_take_the_file_over_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let electron = Electron::opens(dir.path());
    electron.adds("theirs", 300);
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope_| {
        for index in 0..4 {
            let (root, start) = (dir.path(), &start);
            scope_.spawn(move || {
                let store = store(root);
                start.wait();
                let chat = format!("ours{index}");
                store.replace_chat_metadata(&scope(), &chat, &documents(&chat, 20)).unwrap();
                assert_eq!((found(&store, "theirs"), found(&store, &chat)), (8, 8));
            });
        }
    });
    electron.index_is_sound();
    assert_eq!(electron.triggers(), direct_triggers(), "as Electron 0.74 left them");
    electron_goes_on(dir.path());
}
