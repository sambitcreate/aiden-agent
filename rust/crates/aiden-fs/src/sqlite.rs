//! port-of: main/services/sqlite-reclamation.test.ts

//! SQLite maintenance (`main/services/sqlite-reclamation.ts`).
//!
//! Reclaim deleted pages incrementally so a long-lived memory database does not keep its high-water
//! mark forever, without a blocking full `VACUUM`. Existing stores keep their file format.

use rusqlite::Connection;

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
