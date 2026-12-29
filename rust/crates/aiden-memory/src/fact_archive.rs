//! A full scope archives the facts it used least recently instead of refusing new ones
//! (`main/services/memory-store.ts` `archiveLeastRecentlyUsedFacts`, `put`, `search`).
//!
//! An archived fact keeps `state = 'active'` and its text, so a search still finds it and saving
//! it again does not make a second copy. It is not listed and does not count. Facts the person
//! typed (`user_edit`) and always-on facts are never archived.
//!
//! Every function runs inside the caller's `BEGIN IMMEDIATE` transaction.

use rusqlite::{Connection, ErrorCode, OptionalExtension, params};

use crate::store::{MAX_ALWAYS_ON, MemoryError, MemoryFact, MemoryProvenance, fact_from_row};
use crate::writer::{MAX_SCOPE_FACTS, MemoryFactInput, MemoryScope};

/// Active, unexpired, unarchived facts, without `except`.
fn count_active(
    tx: &Connection,
    scope: &MemoryScope,
    now: i64,
    except: Option<&str>,
    always_on_only: bool,
) -> rusqlite::Result<i64> {
    tx.query_row(
        "SELECT count(*) FROM memory_facts
         WHERE scope_kind = ?1 AND scope_id = ?2 AND state = 'active' AND always_on >= ?5
           AND archived_at IS NULL
           AND (expires_at IS NULL OR expires_at > ?3)
           AND (?4 IS NULL OR id <> ?4)",
        params![scope.kind, scope.id, now, except, i64::from(always_on_only)],
        |row| row.get(0),
    )
}

/// How many always-on facts the scope shows, without `except`.
fn count_active_always_on(
    tx: &Connection,
    scope: &MemoryScope,
    now: i64,
    except: Option<&str>,
) -> rusqlite::Result<i64> {
    count_active(tx, scope, now, except, true)
}

/// Archive up to `limit` of the facts used least recently, never one of `keep`. Returns how many.
fn archive_least_recently_used(
    tx: &Connection,
    scope: &MemoryScope,
    now: i64,
    limit: usize,
    keep: &[&str],
) -> rusqlite::Result<usize> {
    let oldest: Vec<String> = tx
        .prepare(
            "SELECT id FROM memory_facts
             WHERE scope_kind = ?1 AND scope_id = ?2 AND state = 'active'
               AND archived_at IS NULL
               AND (expires_at IS NULL OR expires_at > ?3)
               AND always_on = 0 AND provenance_kind <> 'user_edit'
             ORDER BY COALESCE(last_used_at, updated_at) ASC, updated_at ASC, id ASC
             LIMIT ?4",
        )?
        .query_map(params![scope.kind, scope.id, now, (limit + keep.len()) as i64], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut archive = tx.prepare("UPDATE memory_facts SET archived_at = ?1 WHERE id = ?2")?;
    let mut archived = 0;
    for id in oldest.iter().filter(|id| !keep.contains(&id.as_str())).take(limit) {
        archived += archive.execute(params![now, id])?;
    }
    Ok(archived)
}

/// Make the scope hold at least one fact fewer than its maximum, not counting `superseded`.
pub(crate) fn make_room(
    tx: &Connection,
    scope: &MemoryScope,
    now: i64,
    superseded: Option<&str>,
) -> Result<(), MemoryError> {
    let active = count_active(tx, scope, now, superseded, false)? as usize;
    let needed = (active + 1).saturating_sub(MAX_SCOPE_FACTS);
    let keep: Vec<&str> = superseded.into_iter().collect();
    if needed > 0 && archive_least_recently_used(tx, scope, now, needed, &keep)? < needed {
        return Err(MemoryError::Validation("This memory scope is full. Remove some saved facts before adding more."));
    }
    Ok(())
}

/// Bring the archived fact with the text of `input` back in place, as `put` saves it again.
pub(crate) fn unarchive(
    tx: &Connection,
    input: &MemoryFactInput,
    provenance: &MemoryProvenance,
    existing: &MemoryFact,
    now: i64,
) -> Result<MemoryFact, MemoryError> {
    let always_on = input.always_on || existing.always_on;
    if always_on {
        always_on_has_room(tx, &input.scope, now, None)?;
    }
    make_room(tx, &input.scope, now, None)?;
    tx.execute(
        "UPDATE memory_facts
         SET archived_at = NULL, last_used_at = ?1, updated_at = ?1, always_on = ?2, expires_at = ?3
         WHERE id = ?4",
        params![now, i64::from(always_on), input.expires_at.or(existing.expires_at), existing.id],
    )?;
    // Typed by the person now, so it is never archived again.
    if let MemoryProvenance::UserEdit { source_id } = provenance
        && !matches!(existing.provenance, MemoryProvenance::UserEdit { .. })
    {
        tx.execute(
            "UPDATE memory_facts
             SET provenance_kind = 'user_edit', source_id = ?1, source_chat_id = NULL,
               source_message_id = NULL, source_turn_id = NULL
             WHERE id = ?2",
            params![source_id, existing.id],
        )?;
    }
    Ok(tx.query_row("SELECT * FROM memory_facts WHERE id = ?1", params![existing.id], fact_from_row)?)
}

/// Refuses one more always-on fact, not counting `except`, when the scope has the maximum.
pub(crate) fn always_on_has_room(
    tx: &Connection,
    scope: &MemoryScope,
    now: i64,
    except: Option<&str>,
) -> Result<(), MemoryError> {
    if count_active_always_on(tx, scope, now, except)? >= MAX_ALWAYS_ON {
        return Err(MemoryError::Validation("This memory scope already has the maximum always-on facts."));
    }
    Ok(())
}

/// Note that the facts were used.
pub(crate) fn touch_facts<'a>(
    tx: &Connection,
    scope: &MemoryScope,
    ids: impl IntoIterator<Item = &'a str>,
    now: i64,
) -> Result<(), MemoryError> {
    let mut touch = tx.prepare(
        "UPDATE memory_facts SET last_used_at = ?1
         WHERE id = ?2 AND scope_kind = ?3 AND scope_id = ?4 AND state = 'active'",
    )?;
    for id in ids {
        touch.execute(params![now, id, scope.kind, scope.id])?;
    }
    Ok(())
}

/// After a search matched `ids`, best first: bring the archived ones back while the scope has
/// room or can make some, and note the use of all. Returns each live match's `archived_at`.
pub(crate) fn restore_and_touch(
    tx: &Connection,
    scope: &MemoryScope,
    ids: &[&str],
    now: i64,
) -> Result<Vec<(String, Option<i64>)>, MemoryError> {
    // Another program may have changed a match since the search read it.
    let mut current = tx.prepare(
        "SELECT archived_at, always_on FROM memory_facts
         WHERE id = ?1 AND scope_kind = ?2 AND scope_id = ?3 AND state = 'active'
           AND (expires_at IS NULL OR expires_at > ?4)",
    )?;
    let mut always_on = count_active_always_on(tx, scope, now, None)?;
    let mut live: Vec<(&str, Option<i64>)> = Vec::new();
    let mut wanted: Vec<&str> = Vec::new();
    for id in ids {
        let found: Option<(Option<i64>, bool)> = current
            .query_row(params![id, scope.kind, scope.id, now], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((archived_at, is_always_on)) = found else { continue };
        live.push((id, archived_at));
        if archived_at.is_none() || (is_always_on && always_on >= MAX_ALWAYS_ON) {
            continue;
        }
        always_on += i64::from(is_always_on);
        wanted.push(id);
    }
    let matched: Vec<&str> = live.iter().map(|(id, _)| *id).collect();
    if !wanted.is_empty() {
        let active = count_active(tx, scope, now, None, false)? as usize;
        let excess = (active + wanted.len()).saturating_sub(MAX_SCOPE_FACTS);
        let archived = archive_least_recently_used(tx, scope, now, excess, &matched)?;
        wanted.truncate(MAX_SCOPE_FACTS.saturating_sub(active - archived));
        let mut restore = tx.prepare("UPDATE memory_facts SET archived_at = NULL WHERE id = ?1")?;
        for id in &wanted {
            restore.execute(params![id])?;
        }
    }
    touch_facts(tx, scope, matched, now)?;
    Ok(live
        .into_iter()
        .map(|(id, archived_at)| (id.to_owned(), archived_at.filter(|_| !wanted.contains(&id))))
        .collect())
}

/// `None` when another program holds the write lock: a read must not fail because its use could
/// not be noted.
pub(crate) fn unless_locked<T>(noted: Result<T, MemoryError>) -> Result<Option<T>, MemoryError> {
    match noted {
        Ok(value) => Ok(Some(value)),
        Err(MemoryError::Sqlite(error))
            if matches!(error.sqlite_error_code(), Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
