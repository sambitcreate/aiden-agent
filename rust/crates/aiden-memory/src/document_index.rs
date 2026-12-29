//! Who keeps `memory_documents_fts` in step with `memory_documents`.
//!
//! This app and Electron up to v0.74 use two triggers that index each change at once. Later
//! Electron versions and their npm server drop those when they open the file, and use three that
//! add the change to `memory_documents_fts_queue`, for a worker of theirs to index
//! (`main/services/memory-store.ts` openDatabase). With both sets every change is indexed twice,
//! which damages the index. So the triggers are swapped in one transaction, on opening and again
//! before a change to the documents, because the other program may open the file at any time.
//!
//! The empty queue table stays: a running Electron reads it, and finds nothing to do.

use rusqlite::{Connection, Transaction, TransactionBehavior};

/// Whether this app's triggers are there, Electron's are not, and no change waits in the queue.
fn is_direct(db: &Connection) -> rusqlite::Result<bool> {
    let (direct, queued, queue): (i64, i64, bool) = db
        .prepare(
            "SELECT
               (SELECT count(*) FROM sqlite_master WHERE type = 'trigger'
                  AND name IN ('memory_documents_ai', 'memory_documents_ad')),
               (SELECT count(*) FROM sqlite_master WHERE type = 'trigger'
                  AND name IN ('memory_documents_fts_queue_ai', 'memory_documents_fts_queue_ad',
                               'memory_documents_fts_queue_au')),
               EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'memory_documents_fts_queue')",
        )?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    if direct != 2 || queued != 0 {
        return Ok(false);
    }
    Ok(!queue || !db.prepare("SELECT 1 FROM memory_documents_fts_queue LIMIT 1")?.exists([])?)
}

/// Make this app's triggers the only ones, before the transaction changes a document.
///
/// The index is built again from the documents. That covers what still waited in the queue, and
/// repairs an index both sets of triggers have damaged.
pub(crate) fn take(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    if is_direct(tx)? {
        return Ok(());
    }
    if has_queue(tx)? {
        tx.execute_batch("DELETE FROM memory_documents_fts_queue;")?;
    }
    tx.execute_batch(
        "DROP TRIGGER IF EXISTS memory_documents_fts_queue_ai;
         DROP TRIGGER IF EXISTS memory_documents_fts_queue_ad;
         DROP TRIGGER IF EXISTS memory_documents_fts_queue_au;
         CREATE TRIGGER IF NOT EXISTS memory_documents_ai AFTER INSERT ON memory_documents BEGIN
           INSERT INTO memory_documents_fts(rowid, normalized_text) VALUES (new.rowid, new.normalized_text);
         END;
         CREATE TRIGGER IF NOT EXISTS memory_documents_ad AFTER DELETE ON memory_documents BEGIN
           INSERT INTO memory_documents_fts(memory_documents_fts, rowid, normalized_text)
             VALUES ('delete', old.rowid, old.normalized_text);
         END;
         INSERT INTO memory_documents_fts(memory_documents_fts) VALUES ('rebuild');",
    )
}

/// [`take`] on opening the file; asks for the write lock only when there is something to change.
pub(crate) fn take_on_open(db: &Connection) -> rusqlite::Result<()> {
    if is_direct(db)? {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    take(&tx)?;
    tx.commit()
}

/// Tell a running Electron that documents changed. It keeps a copy of each chat's rows until the
/// queue's row counter moves, and the counter no longer moves by itself without its triggers.
pub(crate) fn note_change(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    if !has_queue(tx)? {
        return Ok(());
    }
    if tx.execute("UPDATE sqlite_sequence SET seq = seq + 1 WHERE name = 'memory_documents_fts_queue'", [])? == 0 {
        tx.execute("INSERT INTO sqlite_sequence (name, seq) VALUES ('memory_documents_fts_queue', 1)", [])?;
    }
    Ok(())
}

fn has_queue(db: &Connection) -> rusqlite::Result<bool> {
    db.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'memory_documents_fts_queue'")?.exists([])
}
