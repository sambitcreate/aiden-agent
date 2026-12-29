//! What a session does with its shell's output, whichever way the shell runs: save it to history,
//! show it, and answer what the program asked the terminal.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::Clock;

use super::watch::ForegroundWatch;
use super::{SharedSession, lock};
use crate::history::{HistoryLog, incomplete_utf8_tail, sanitize_terminal_history_chunk};
use crate::publish::WakePacer;

/// Decodes text whose characters may be split across reads.
#[derive(Default)]
struct Decoder {
    /// The head of a character split across reads, decoded with the next read.
    carry: Vec<u8>,
}

impl Decoder {
    fn decode(&mut self, bytes: &[u8]) -> String {
        self.carry.extend_from_slice(bytes);
        let whole = self.carry.len() - incomplete_utf8_tail(&self.carry);
        let text = String::from_utf8_lossy(self.carry.get(..whole).unwrap_or_default()).into_owned();
        self.carry.drain(..whole);
        text
    }
}

/// One stream of a session's output.
pub(super) struct Ingest {
    pub(super) shared: Arc<Mutex<SharedSession>>,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) wake: Arc<WakePacer>,
    watch: Arc<ForegroundWatch>,
    history: Arc<Mutex<HistoryLog>>,
    saved: Decoder,
    shown: Decoder,
    pending_control_seq: String,
}

impl Ingest {
    pub(super) fn new(
        shared: Arc<Mutex<SharedSession>>,
        clock: Arc<dyn Clock>,
        wake: Arc<WakePacer>,
        history: Arc<Mutex<HistoryLog>>,
        watch: Arc<ForegroundWatch>,
    ) -> Self {
        let (saved, shown) = (Decoder::default(), Decoder::default());
        Self { shared, clock, wake, watch, history, saved, shown, pending_control_seq: String::new() }
    }

    /// Saves `bytes` to the workspace's history.
    pub(super) fn save(&mut self, bytes: &[u8]) {
        let sanitized = sanitize_terminal_history_chunk(&self.pending_control_seq, &self.saved.decode(bytes));
        self.pending_control_seq = sanitized.pending_control_sequence;
        if !sanitized.visible_text.is_empty() {
            self.history.lock().unwrap_or_else(PoisonError::into_inner).append(&sanitized.visible_text);
        }
    }

    /// Saves `bytes`, which the screen has from elsewhere, and keeps them for whoever reads the
    /// output as text.
    pub(super) fn catch_up(&mut self, bytes: &[u8]) {
        self.save(bytes);
        let decoded = self.shown.decode(bytes);
        lock(&self.shared).output.keep(&decoded);
    }

    /// Shows `bytes` and wakes the app. Returns the device attribute and cursor reports the
    /// program is owed.
    pub(super) fn show(&mut self, bytes: &[u8]) -> Vec<u8> {
        let now = self.clock.now_ms();
        let decoded = self.shown.decode(bytes);
        let (replies, sync_open) = {
            let mut guard = lock(&self.shared);
            guard.output.append(&decoded);
            guard.screen.write_bytes(bytes, now);
            guard.revision += 1;
            (guard.screen.take_responses(), guard.screen.sync_deadline_ms().is_some())
        };
        if sync_open {
            // An unfinished redraw appears at its timeout without other input.
            let shared = Arc::clone(&self.shared);
            self.wake.wake_at(move || lock(&shared).screen.sync_deadline_ms());
        }
        replies
    }

    /// Wakes the app for output [`Self::show`] has shown.
    pub(super) fn wake(&self) {
        self.wake.output();
    }

    /// The shell is gone.
    pub(super) fn end(&self) {
        let mut guard = lock(&self.shared);
        guard.exited = true;
        guard.foreground.clear();
        guard.revision += 1;
        drop(guard);
        self.watch.shell_exited();
        self.wake.wake_now();
    }
}
