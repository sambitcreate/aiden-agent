//! Inbox triage state controller (TS `renderer/lib/use-inbox-triage.ts`).
//!
//! Pure state machine managing the optimistic triage overlay, pending-read tracking
//! for unseen failed runs, merged 5-second Undo toast, and conflict/error reporting.

use std::collections::HashMap;

use crate::inbox::state::{ChatTriageEntry, ChatTriagePatch, ChatTriageResult};
use crate::inbox::triage::{
    ClockFormat, InboxReadBoundary, InboxTriageKind, InboxTriageTarget, InboxTriageUndoBatch, InboxTriageUndoItem,
    format_snooze_until, inbox_triage_patch, inbox_triage_toast_title, inbox_triage_undo_conflict_text,
    inbox_triage_undo_writes, merge_inbox_triage_undo, newer_triage, predict_triage, settled_triage_overlay_keys,
};
use crate::sidebar::organize::LOCAL_SIDEBAR_HOST_ID;

const FAILED_MESSAGE: &str = "Aiden could not update that chat.";
const READ_FAILED_MESSAGE: &str = "Aiden could not mark that chat read.";
const CONFLICT_MESSAGE: &str = "That chat changed on another device. Try again.";

/// Strip Electron's `Error invoking remote method '...': Error: ` wrapper if present.
#[must_use]
pub fn user_facing_error_message(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return fallback.to_owned();
    }
    let after_remote = if let Some(rest) = trimmed.strip_prefix("Error invoking remote method ") {
        rest.find("': ").map(|idx| &rest[idx + 3..]).unwrap_or(trimmed)
    } else {
        trimmed
    };
    let cleaned = after_remote.strip_prefix("Error: ").unwrap_or(after_remote).trim();
    if cleaned.is_empty() { fallback.to_owned() } else { cleaned.to_owned() }
}

/// One row passed to `InboxTriageController::begin_act`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxTriageRow {
    pub target: InboxTriageTarget,
    pub reported: Option<ChatTriageEntry>,
    pub read_through: Option<InboxReadBoundary>,
}

/// A write the host must execute (in order per host).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingTriageWrite {
    pub row: InboxTriageRow,
    pub patch: ChatTriagePatch,
    pub if_revision: f64,
}

/// Outcome of one host triage write.
#[derive(Debug, Clone, PartialEq)]
pub enum TriageWriteOutcome {
    Result(ChatTriageResult),
    Error(String),
}

/// What the UI shows for the single `inbox-triage` toast.
#[derive(Debug, Clone, PartialEq)]
pub struct TriageToast {
    pub title: String,
    pub has_undo: bool,
    pub is_error: bool,
}

/// Token representing an in-flight `act` call, passed back into `finish_act`.
#[derive(Debug, Clone)]
pub struct InFlightAct {
    pub kind: InboxTriageKind,
    pub until: Option<f64>,
    pub rows: Vec<InboxTriageRow>,
    pub before: Vec<Option<ChatTriageEntry>>,
    pub patch: ChatTriagePatch,
    pub has_mark_read: bool,
}

/// Token representing an in-flight `undo` call, passed back into `finish_undo`.
#[derive(Debug, Clone)]
pub struct InFlightUndo {
    pub rows: Vec<InboxTriageRow>,
    pub shown: Vec<Option<ChatTriageEntry>>,
}

/// Effects returned by `finish_act`.
#[derive(Debug, Clone, Default)]
pub struct FinishActEffects {
    /// Rows whose triage write succeeded and should now have `markRead` sent (if requested).
    pub rows_to_mark_read: Vec<InboxTriageRow>,
    /// Error toast messages to show.
    pub error_toasts: Vec<String>,
}

/// Explicit state machine mirroring `useInboxTriage`.
#[derive(Debug, Default)]
pub struct InboxTriageController {
    /// Local host triage snapshot (`chats:triage` / `chats:triage-changed`).
    pub local: HashMap<String, ChatTriageEntry>,
    /// Optimistic overlay keyed by `project_order_key(host_id, chat_id)`.
    pub overlay: HashMap<String, ChatTriageEntry>,
    /// Rows optimistically marked read alongside Done/Snooze.
    pub reads_pending: HashMap<String, InboxReadBoundary>,
    /// Current merged Undo batch.
    pub undo_batch: Option<InboxTriageUndoBatch>,
    /// Latest `inbox-triage` toast (Undo or Undo conflict/error), if visible.
    pub triage_toast: Option<TriageToast>,
    /// Error toasts emitted (tests inspect this; desktop drains to feedback).
    pub error_toasts: Vec<String>,
    /// Keys passed to `onRestore` when Undo starts.
    pub restored_batches: Vec<Vec<String>>,
}

impl InboxTriageController {
    /// Create a controller seeded with a local triage snapshot.
    #[must_use]
    pub fn new(local: HashMap<String, ChatTriageEntry>) -> Self {
        Self { local, ..Self::default() }
    }

    /// Update the local triage snapshot and settle any overlay entries that the host has caught up to.
    pub fn set_local_snapshot(
        &mut self,
        local: HashMap<String, ChatTriageEntry>,
        reported: Option<&HashMap<String, ChatTriageEntry>>,
    ) {
        self.local = local;
        self.settle_overlay(reported);
    }

    /// Drop overlay entries whose host reported the same or newer revision.
    pub fn settle_overlay(&mut self, reported: Option<&HashMap<String, ChatTriageEntry>>) {
        if self.overlay.is_empty() {
            return;
        }
        let settled = settled_triage_overlay_keys(&self.overlay, Some(&self.local), reported);
        for key in settled {
            self.overlay.remove(&key);
        }
    }

    /// `entryFor(row)`: the newer of the host's reported entry and this device's overlay.
    #[must_use]
    pub fn entry_for(&self, row: &InboxTriageRow) -> Option<ChatTriageEntry> {
        let reported = if row.target.host_id == LOCAL_SIDEBAR_HOST_ID {
            self.local.get(&row.target.chat_id)
        } else {
            row.reported.as_ref()
        };
        newer_triage(reported, self.overlay.get(&row.target.key)).cloned()
    }

    /// Drop keys from `reads_pending`.
    pub fn settle_reads(&mut self, keys: &[String]) {
        for key in keys {
            self.reads_pending.remove(key);
        }
    }

    /// Start an optimistic triage action (`act`). Returns the in-flight token and writes to send.
    pub fn begin_act(
        &mut self,
        kind: InboxTriageKind,
        rows: Vec<InboxTriageRow>,
        until: Option<f64>,
        has_mark_read: bool,
        now: f64,
    ) -> (InFlightAct, Vec<PendingTriageWrite>) {
        let patch = inbox_triage_patch(kind, until);
        let before: Vec<Option<ChatTriageEntry>> = rows.iter().map(|r| self.entry_for(r)).collect();
        if has_mark_read {
            for row in &rows {
                self.reads_pending.insert(row.target.key.clone(), row.read_through.clone().unwrap_or_default());
            }
        }
        let mut writes = Vec::with_capacity(rows.len());
        for (row, prev) in rows.iter().zip(before.iter()) {
            let predicted = predict_triage(prev.as_ref(), &patch, now);
            self.overlay.insert(row.target.key.clone(), predicted);
            writes.push(PendingTriageWrite {
                row: row.clone(),
                patch: patch.clone(),
                if_revision: prev.as_ref().map_or(0.0, |e| e.revision),
            });
        }
        let token = InFlightAct { kind, until, rows, before, patch, has_mark_read };
        (token, writes)
    }

    /// Settle the outcomes of an in-flight `act`.
    pub fn finish_act(
        &mut self,
        token: InFlightAct,
        outcomes: Vec<TriageWriteOutcome>,
        now: f64,
        utc_offset_ms: i64,
        clock: ClockFormat,
    ) -> FinishActEffects {
        let mut items: Vec<InboxTriageUndoItem> = Vec::new();
        let mut written: Vec<InboxTriageRow> = Vec::new();
        let mut failure: Option<String> = None;

        for ((row, prev), outcome) in token.rows.iter().zip(token.before.iter()).zip(outcomes) {
            match outcome {
                TriageWriteOutcome::Result(ChatTriageResult::Ok(entry)) => {
                    written.push(row.clone());
                    items.push(InboxTriageUndoItem {
                        target: row.target.clone(),
                        before: prev.clone(),
                        last_assistant_at: row.read_through.as_ref().and_then(|r| r.last_assistant_at),
                        patch: token.patch.clone(),
                        revision: entry.revision,
                    });
                    self.overlay.insert(row.target.key.clone(), entry);
                }
                TriageWriteOutcome::Result(ChatTriageResult::RevisionConflict { .. }) => {
                    if failure.is_none() {
                        failure = Some(CONFLICT_MESSAGE.to_owned());
                    }
                    self.rollback_row(row, prev.as_ref());
                }
                TriageWriteOutcome::Result(ChatTriageResult::Invalid) => {
                    if failure.is_none() {
                        failure = Some(FAILED_MESSAGE.to_owned());
                    }
                    self.rollback_row(row, prev.as_ref());
                }
                TriageWriteOutcome::Error(raw) => {
                    if failure.is_none() {
                        failure = Some(user_facing_error_message(&raw, FAILED_MESSAGE));
                    }
                    self.rollback_row(row, prev.as_ref());
                }
            }
        }

        let mut effects = FinishActEffects::default();
        if let Some(msg) = failure {
            self.error_toasts.push(msg.clone());
            effects.error_toasts.push(msg);
        }

        if token.has_mark_read {
            let written_keys: Vec<&str> = written.iter().map(|r| r.target.key.as_str()).collect();
            let refused: Vec<String> = token
                .rows
                .iter()
                .filter(|r| !written_keys.contains(&r.target.key.as_str()))
                .map(|r| r.target.key.clone())
                .collect();
            self.settle_reads(&refused);
            effects.rows_to_mark_read = written;
        }

        if items.is_empty() {
            return effects;
        }

        let next_batch = InboxTriageUndoBatch { kind: token.kind, items, at: now, until: token.until };
        let merged = merge_inbox_triage_undo(self.undo_batch.as_ref(), next_batch);
        let title = inbox_triage_toast_title(merged.kind, merged.items.len(), merged.until, |at| {
            format_snooze_until(at, now, utc_offset_ms, clock)
        });
        self.undo_batch = Some(merged);
        self.triage_toast = Some(TriageToast { title, has_undo: true, is_error: false });
        effects
    }

    /// Report that a post-triage `markRead` call failed for `row_key`.
    pub fn mark_read_failed(&mut self, row_key: &str, raw_error: &str) -> String {
        self.reads_pending.remove(row_key);
        let msg = user_facing_error_message(raw_error, READ_FAILED_MESSAGE);
        self.error_toasts.push(msg.clone());
        msg
    }

    /// Trigger Undo for the active `undo_batch`. Returns `None` if there is no batch to undo.
    pub fn begin_undo(&mut self, now: f64) -> Option<(InFlightUndo, Vec<PendingTriageWrite>)> {
        let batch = self.undo_batch.take()?;
        self.triage_toast = None;
        let undo_writes = inbox_triage_undo_writes(&batch);
        let rows: Vec<InboxTriageRow> = batch
            .items
            .iter()
            .map(|item| InboxTriageRow { target: item.target.clone(), reported: None, read_through: None })
            .collect();
        let shown: Vec<Option<ChatTriageEntry>> = rows.iter().map(|r| self.entry_for(r)).collect();
        self.restored_batches.push(rows.iter().map(|r| r.target.key.clone()).collect());

        let mut writes = Vec::with_capacity(rows.len());
        for ((row, cur), uw) in rows.iter().zip(shown.iter()).zip(undo_writes) {
            let predicted = predict_triage(cur.as_ref(), &uw.patch, now);
            self.overlay.insert(row.target.key.clone(), predicted);
            writes.push(PendingTriageWrite { row: row.clone(), patch: uw.patch, if_revision: uw.if_revision });
        }
        Some((InFlightUndo { rows, shown }, writes))
    }

    /// Settle the outcomes of an in-flight `undo`.
    pub fn finish_undo(&mut self, token: InFlightUndo, outcomes: Vec<TriageWriteOutcome>) {
        let mut conflicts = 0usize;
        let mut failure: Option<String> = None;

        for ((row, prev_shown), outcome) in token.rows.iter().zip(token.shown.iter()).zip(outcomes) {
            match outcome {
                TriageWriteOutcome::Result(ChatTriageResult::Ok(entry)) => {
                    self.overlay.insert(row.target.key.clone(), entry);
                }
                TriageWriteOutcome::Result(ChatTriageResult::RevisionConflict { .. }) => {
                    conflicts += 1;
                    self.rollback_row(row, prev_shown.as_ref());
                }
                TriageWriteOutcome::Result(ChatTriageResult::Invalid) => {
                    if failure.is_none() {
                        failure = Some(FAILED_MESSAGE.to_owned());
                    }
                    self.rollback_row(row, prev_shown.as_ref());
                }
                TriageWriteOutcome::Error(raw) => {
                    if failure.is_none() {
                        failure = Some(user_facing_error_message(&raw, FAILED_MESSAGE));
                    }
                    self.rollback_row(row, prev_shown.as_ref());
                }
            }
        }

        if conflicts > 0 {
            self.triage_toast = Some(TriageToast {
                title: inbox_triage_undo_conflict_text(conflicts, token.rows.len()),
                has_undo: false,
                is_error: false,
            });
        } else if let Some(msg) = failure {
            self.triage_toast = Some(TriageToast { title: msg, has_undo: false, is_error: true });
        }
    }

    fn rollback_row(&mut self, row: &InboxTriageRow, prev: Option<&ChatTriageEntry>) {
        if row.target.host_id == LOCAL_SIDEBAR_HOST_ID {
            self.overlay.remove(&row.target.key);
        } else if let Some(entry) = prev {
            self.overlay.insert(row.target.key.clone(), entry.clone());
        } else {
            self.overlay.remove(&row.target.key);
        }
    }
}
