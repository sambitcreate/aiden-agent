//! Coalesced `index.json` rewrite scheduler and per-chat transaction marker tracking
//! (`main/services/chat-store-core.ts`, origin/main `#1165`).
//!
//! Rapid `append_message` writes update the in-memory index memo immediately and keep
//! `.chat-transaction.<id>.pending` on disk until the coalesced durable `index.json` write
//! commits. Per-chat generation counters ensure an in-flight flush never clears a marker for a
//! newer write to the same chat.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use aiden_core::IdSource;
use aiden_json::Object;

use super::{ChatStoreIo, FileStamp, INDEX, Inner, Listeners, Result, is_not_found, rows_json, sorted_newest_first};
use crate::triage::TriageTimer;

/// Per-store coalesced `index.json` flush state stored on [`Inner`].
#[derive(Default)]
pub(super) struct CoalesceState {
    pub(super) index_dirty: bool,
    pub(super) tx_gen: HashMap<String, u64>,
}

impl CoalesceState {
    pub(super) fn is_pending(&self) -> bool {
        self.index_dirty || !self.tx_gen.is_empty()
    }

    pub(super) fn clear_all(&mut self) {
        self.index_dirty = false;
        self.tx_gen.clear();
    }

    /// Bumps an existing coalesced transaction generation (returning `true` when the marker file
    /// already exists on disk from a prior coalesced write in this process).
    pub(super) fn bump_if_tracked(&mut self, id: &str) -> bool {
        if let Some(generation) = self.tx_gen.get_mut(id) {
            *generation += 1;
            true
        } else {
            false
        }
    }

    /// Marks `id` as having a live coalesced transaction marker and marks the index dirty.
    pub(super) fn mark_dirty(&mut self, id: &str) {
        self.index_dirty = true;
        self.tx_gen.entry(id.to_owned()).or_insert(1);
    }

    /// Removes `id` from coalesced tracking (e.g. after immediate non-coalesced commit or delete).
    pub(super) fn untrack(&mut self, id: &str) -> bool {
        let removed = self.tx_gen.remove(id).is_some();
        if self.tx_gen.is_empty() {
            self.index_dirty = false;
        }
        removed
    }
}

/// Timer + weak-reference driver that flushes coalesced `index.json` updates without keeping
/// [`super::ChatStore`] alive after drop.
pub(super) struct IndexCoalescer {
    delay_ms: u64,
    timer: Arc<dyn TriageTimer>,
    armed_handle: Mutex<Option<u64>>,
    dir: PathBuf,
    io: Arc<dyn ChatStoreIo>,
    ids: Arc<dyn IdSource>,
    inner: Weak<Mutex<Inner>>,
    index_listeners: Weak<Listeners<dyn Fn() + Send + Sync>>,
}

impl IndexCoalescer {
    pub(super) fn new(
        delay_ms: u64,
        timer: Arc<dyn TriageTimer>,
        dir: PathBuf,
        io: Arc<dyn ChatStoreIo>,
        ids: Arc<dyn IdSource>,
        inner: Weak<Mutex<Inner>>,
        index_listeners: Weak<Listeners<dyn Fn() + Send + Sync>>,
    ) -> Arc<Self> {
        Arc::new(Self { delay_ms, timer, armed_handle: Mutex::new(None), dir, io, ids, inner, index_listeners })
    }

    pub(super) fn enabled(&self) -> bool {
        self.delay_ms > 0
    }

    /// Cancels any armed flush timer.
    pub(super) fn cancel_timer(&self) {
        let mut slot = self.armed_handle.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(handle) = slot.take() {
            self.timer.clear(handle);
        }
    }

    /// Arms the flush timer if coalescing is enabled and no timer is currently pending.
    pub(super) fn schedule(self: &Arc<Self>) {
        if self.delay_ms == 0 {
            return;
        }
        let mut slot = self.armed_handle.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_some() {
            return;
        }
        let weak_self = Arc::downgrade(self);
        let handle = self.timer.set(
            Arc::new(move || {
                let Some(coalescer) = weak_self.upgrade() else { return };
                {
                    let mut guard = coalescer.armed_handle.lock().unwrap_or_else(PoisonError::into_inner);
                    *guard = None;
                }
                // Transaction markers remain on disk and reconcile_needed is set on failure.
                drop(coalescer.flush_now());
            }),
            self.delay_ms,
        );
        *slot = Some(handle);
    }

    /// Immediately flushes any pending coalesced `index.json` rewrite and clears only the
    /// `.chat-transaction.<id>.pending` markers whose generation still matches the flushed snapshot.
    pub(super) fn flush_now(&self) -> Result<()> {
        self.cancel_timer();
        let Some(inner_arc) = self.inner.upgrade() else { return Ok(()) };
        let (result, writes) = {
            let mut inner = inner_arc.lock().unwrap_or_else(PoisonError::into_inner);
            if !inner.coalesce.is_pending() {
                return Ok(());
            }
            let res = self.flush_locked(&mut inner);
            let writes = std::mem::take(&mut inner.index_writes);
            (res, writes)
        };
        if writes > 0
            && let Some(listeners_arc) = self.index_listeners.upgrade()
        {
            let listeners: Vec<Arc<dyn Fn() + Send + Sync>> = listeners_arc
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .map(|(_, f)| Arc::clone(f))
                .collect();
            for _ in 0..writes {
                for listener in &listeners {
                    listener();
                }
            }
        }
        result
    }

    fn flush_locked(&self, inner: &mut Inner) -> Result<()> {
        let snapshot: Vec<(String, u64)> =
            inner.coalesce.tx_gen.iter().map(|(id, generation)| (id.clone(), *generation)).collect();
        let index = match inner.memo.clone() {
            Some(memo) => memo,
            None => {
                inner.reconcile_needed = true;
                inner.coalesce.clear_all();
                return Ok(());
            }
        };
        let commit = self.write_index_durably(inner, index);
        if let Err(err) = commit {
            inner.reconcile_needed = true;
            return Err(err);
        }
        inner.coalesce.index_dirty = false;
        let mut removed_any = false;
        for (id, expected_gen) in snapshot {
            if inner.coalesce.tx_gen.get(&id) == Some(&expected_gen) {
                inner.coalesce.tx_gen.remove(&id);
                let marker = self.dir.join(format!(".chat-transaction.{id}.pending"));
                match fs::remove_file(&marker) {
                    Ok(()) => removed_any = true,
                    Err(e) if is_not_found(&e) => {}
                    Err(e) => {
                        inner.reconcile_needed = true;
                        return Err(e.into());
                    }
                }
            }
        }
        if removed_any {
            self.sync_dir_durably(inner, &self.dir)?;
        }
        Ok(())
    }

    fn write_index_durably(&self, inner: &mut Inner, index: Vec<Object>) -> Result<()> {
        let sorted = sorted_newest_first(index);
        let staged = self.dir.join(format!(".{INDEX}.{}.coalesced-index.tmp", self.ids.uuid()));
        let index_path = self.dir.join(INDEX);
        inner.memo = None;
        inner.memo_stamp = None;
        let published = (|| -> Result<()> {
            let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&staged)?;
            file.write_all(rows_json(&sorted).as_bytes())?;
            drop(file);
            self.io.sync_file(&staged)?;
            fs::rename(&staged, &index_path)?;
            self.sync_dir_durably(inner, &self.dir)
        })();
        let cleaned = match fs::remove_file(&staged) {
            Ok(()) => self.sync_dir_durably(inner, &self.dir),
            Err(e) if is_not_found(&e) => Ok(()),
            Err(e) => Err(e.into()),
        };
        published?;
        cleaned?;
        inner.memo = Some(sorted);
        inner.memo_stamp = FileStamp::of(&index_path)?.map(|stamp| stamp.to_string());
        inner.index_writes += 1;
        Ok(())
    }

    fn sync_dir_durably(&self, inner: &mut Inner, directory: &Path) -> Result<()> {
        inner.pending_directory_sync = Some(directory.to_path_buf());
        self.io.sync_directory(directory)?;
        inner.pending_directory_sync = None;
        Ok(())
    }
}

impl Drop for IndexCoalescer {
    fn drop(&mut self) {
        self.cancel_timer();
    }
}
