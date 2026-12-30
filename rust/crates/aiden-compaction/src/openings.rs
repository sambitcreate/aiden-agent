//! Journals being opened, by chat (`opening: Map<string, Promise>`, `pi-compaction-session-store.ts:1792`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type Line = Arc<tokio::sync::Mutex<()>>;

/// Whoever opens a chat's journal while another does waits here and then finds that journal open.
#[derive(Default)]
pub(crate) struct Openings(Mutex<BTreeMap<String, Line>>);

/// One open that waits or is under way, until it is dropped.
pub(crate) struct Opening<'a> {
    openings: &'a Openings,
    chat_id: &'a str,
    line: Option<Line>,
    turn: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Openings {
    fn lines(&self) -> MutexGuard<'_, BTreeMap<String, Line>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Resolves when no one else opens `chat_id`. The caller looks again whether it is open now.
    pub(crate) async fn enter<'a>(&'a self, chat_id: &'a str) -> Opening<'a> {
        let line = self.lines().entry(chat_id.to_owned()).or_default().clone();
        // Made before the wait: a caller that gives up while it waits leaves the line too.
        let mut opening = Opening { openings: self, chat_id, line: Some(line.clone()), turn: None };
        opening.turn = Some(line.lock_owned().await);
        opening
    }

    pub(crate) fn contains(&self, chat_id: &str) -> bool {
        self.lines().contains_key(chat_id)
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let mut lines = self.openings.lines();
        self.turn = None;
        self.line = None;
        // Lines are only cloned under this lock, so the last one out sees the map's own.
        if lines.get(self.chat_id).is_some_and(|line| Arc::strong_count(line) == 1) {
            lines.remove(self.chat_id);
        }
    }
}
