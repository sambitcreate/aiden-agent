//! Sending a failed message again under the id it had.
//!
//! The failed attempt gives the id up and remembers it, so the message is new again and both attempts
//! can still be told apart.

use std::collections::HashSet;

use rusqlite::{Connection, params};
use serde_json::{Map, Value};

use super::commit::Commit;
use super::text;
use crate::durable_harness::{DurableError, map_sqlite_err};

/// On a failed attempt: the id it gave up.
const RESENT_AS: &str = "resentAs";

/// Turn the record of a failed attempt into one that no longer answers to its id.
pub(super) fn give_up_id(record: &mut Map<String, Value>) {
    if let Some(id) = record.shift_remove("requestId") {
        record.insert(RESENT_AS.to_owned(), id);
    }
}

impl Commit<'_> {
    /// Free `request_id` when the message that has it failed. Returns whether it did.
    pub(crate) fn release_failed(&mut self, conversation: i64, request_id: &str) -> Result<bool, DurableError> {
        let ids: Vec<i64> = {
            let mut found = self
                .conn()
                .prepare(
                    "SELECT id FROM submissions
                     WHERE conversation_id = ?1 AND request_id = ?2 AND status = 'unanswered'",
                )
                .map_err(map_sqlite_err)?;
            let rows = found.query_map(params![conversation, request_id], |row| row.get(0)).map_err(map_sqlite_err)?;
            rows.collect::<Result<_, _>>().map_err(map_sqlite_err)?
        };
        let mut released = false;
        for id in ids {
            let Some(mut record) = self.submission(id)? else { continue };
            // Stopped is not failed: the person ended it.
            if text(&record, "reason") == Some("aborted") {
                continue;
            }
            give_up_id(&mut record);
            self.conn()
                .execute("UPDATE submissions SET request_id = NULL WHERE id = ?1", params![id])
                .map_err(map_sqlite_err)?;
            self.update_submission(id, &record)?;
            released = true;
        }
        Ok(released)
    }
}

/// The entries of failed messages that were sent again.
pub(crate) fn resent_entries(conn: &Connection, conversation: i64) -> Result<HashSet<u64>, DurableError> {
    let mut found = conn
        .prepare(&format!(
            "SELECT json_extract(old.record, '$.entry') FROM submissions AS old
             WHERE old.conversation_id = ?1 AND old.status = 'unanswered' AND old.request_id IS NULL
             AND json_extract(old.record, '$.entry') IS NOT NULL
             AND EXISTS (SELECT 1 FROM submissions AS again WHERE again.conversation_id = ?1
                 AND again.request_id = json_extract(old.record, '$.{RESENT_AS}'))"
        ))
        .map_err(map_sqlite_err)?;
    let rows = found.query_map(params![conversation], |row| row.get::<_, i64>(0)).map_err(map_sqlite_err)?;
    rows.map(|id| id.map(i64::unsigned_abs).map_err(map_sqlite_err)).collect()
}
