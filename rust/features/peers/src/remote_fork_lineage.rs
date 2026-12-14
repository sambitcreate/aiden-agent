//! `useRemoteForkLineage` (`renderer/main/remote-chat-view.tsx`): a fork's lineage with its
//! summary. Feed rows carry the lineage without the summary, so a listed fork reads its chat once.
//! While the summary is pending or failed it can still change elsewhere (it settles, or another
//! device retries or skips it), and each such change moves the row's revision, so the chat is
//! read again whenever the row moved since the last read. A chat too large for one read keeps the
//! feed's lineage and shows no summary card.
//!
//! The React hook is a query plus refs; here it is a small state machine the pane drives on each
//! render ([`RemoteForkLineage::render`]) and from its background read
//! ([`RemoteForkLineage::finish_read`]).

use aiden_json::Value;

/// `forkSummaryHoldsSend` (injected so this crate keeps its dependencies).
pub type HoldsSend = fn(Option<&Value>) -> bool;

/// `ForkLineageRead`: a fork's lineage, with the feed revision its row had when the read started.
#[derive(Debug, Clone, PartialEq)]
struct ForkLineageRead {
    forked_from: Option<Value>,
    feed_revision: Option<String>,
}

/// One chat's fork-lineage query.
#[derive(Debug, Clone)]
pub struct RemoteForkLineage {
    holds_send: HoldsSend,
    chat_key: String,
    /// `currentRevision.current`: the row revision of the latest render.
    current_revision: Option<String>,
    reading: bool,
    /// `None`: not read yet (or invalidated); `Some(None)`: the read failed (`retry: false`).
    read: Option<Option<ForkLineageRead>>,
    generation: u64,
}

/// A read the pane must start now (`queryFn`), stamped with the row revision it started from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkLineageReadTicket {
    chat_key: String,
    generation: u64,
    feed_revision: Option<String>,
}

/// `beginUpdate()`: an action's answer describes the host as of the row the action started from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkLineageUpdate {
    chat_key: String,
    start_revision: Option<String>,
}

impl RemoteForkLineage {
    /// An empty query.
    pub fn new(holds_send: HoldsSend) -> Self {
        Self { holds_send, chat_key: String::new(), current_revision: None, reading: false, read: None, generation: 0 }
    }

    /// One render of the hook for `chat_key` (`enabled = Boolean(listed) &&
    /// capabilities.has("messagesWindow")`). Returns the read to start when the chat has not been
    /// read yet, or its row moved while the summary can still change (`movedElsewhere`).
    pub fn render(
        &mut self,
        chat_key: &str,
        listed: Option<&Value>,
        messages_window: bool,
        row_revision: Option<&str>,
    ) -> Option<ForkLineageReadTicket> {
        if self.chat_key != chat_key {
            *self =
                Self { chat_key: chat_key.to_owned(), generation: self.generation + 1, ..Self::new(self.holds_send) };
        }
        self.current_revision = row_revision.map(str::to_owned);
        if listed.is_none() || !messages_window || self.reading {
            return None;
        }
        let start = match &self.read {
            None => true,
            Some(Some(read)) => {
                (self.holds_send)(read.forked_from.as_ref())
                    && row_revision.is_some()
                    && self.current_revision != read.feed_revision
            }
            Some(None) => false,
        };
        if !start {
            return None;
        }
        self.reading = true;
        self.generation += 1;
        Some(ForkLineageReadTicket {
            chat_key: self.chat_key.clone(),
            generation: self.generation,
            feed_revision: self.current_revision.clone(),
        })
    }

    /// The read settled: `Ok(forkedFrom)` (already mapped), or `Err(())` when it failed.
    pub fn finish_read(&mut self, ticket: ForkLineageReadTicket, result: Result<Option<Value>, ()>) {
        if ticket.chat_key != self.chat_key || ticket.generation != self.generation {
            return;
        }
        self.reading = false;
        self.read =
            Some(result.ok().map(|forked_from| ForkLineageRead { forked_from, feed_revision: ticket.feed_revision }));
    }

    /// `forkedFrom`: the chat's own read once it answered, else the feed row's.
    pub fn forked_from(&self, listed: Option<&Value>, messages_window: bool) -> Option<Value> {
        let read = self.read.as_ref().and_then(Option::as_ref).and_then(|read| read.forked_from.as_ref());
        match read {
            Some(forked) if listed.is_some() && messages_window => Some(forked.clone()),
            _ => listed.cloned(),
        }
    }

    /// `beginUpdate()`.
    pub fn begin_update(&self) -> ForkLineageUpdate {
        ForkLineageUpdate { chat_key: self.chat_key.clone(), start_revision: self.current_revision.clone() }
    }

    /// The returned `(lineage) => void`: the answer replaces the read while the row has not moved
    /// since the action started; otherwise the chat is read again (`invalidateQueries`).
    pub fn apply_update(&mut self, update: ForkLineageUpdate, forked_from: Option<Value>) {
        if update.chat_key != self.chat_key {
            return;
        }
        if self.current_revision == update.start_revision {
            self.read = Some(Some(ForkLineageRead { forked_from, feed_revision: update.start_revision }));
        } else {
            // The row moved while the action ran, so the answer may be older than what the pane
            // already shows. Read the chat again instead.
            self.read = None;
            self.reading = false;
            self.generation += 1;
        }
    }
}
