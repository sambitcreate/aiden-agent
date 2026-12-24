//! Follows one paired host's Bot conversation (`renderer/lib/hosts/remote-bot-session-follower.ts`):
//! a fresh read of the session, then the shared live stream's events in `(epoch, seq)` order. A
//! gap, a new epoch or a reconnect's snapshot replaces the view, so it never drifts from the host's
//! durable transcript.
//!
//! The follower does no work itself: each call returns the requests to make, and their answers come
//! back by number, so an answer the follower has moved past is recognized and dropped.

use std::collections::HashSet;

use crate::remote_bot_session::{
    RemoteBotEventKind, RemoteBotSessionEntriesPage, RemoteBotSessionEvent, RemoteBotSessionView, RemoteBotSessionWire,
    apply_remote_bot_session_event, carry_older_remote_bot_entries, remote_bot_session_view,
    with_older_remote_bot_entries, with_reread_older_remote_bot_entries,
};

/// The host's largest page (`limit`, revision 67).
const OLDER_PAGE_MAX: usize = 200;
/// At most this many kept entries a re-read didn't reach are asked about.
const KEPT_PROBE_MAX: usize = 8;

/// A refused or failed operation on a paired host (`PeerOperationOutcome`'s error).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteCallError {
    pub code: String,
    pub message: String,
    pub status: Option<u16>,
    pub remote_code: Option<String>,
    pub retryable: Option<bool>,
}

impl RemoteCallError {
    pub fn new(code: &str, message: &str) -> Self {
        Self { code: code.to_owned(), message: message.to_owned(), ..Self::default() }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub fn with_remote_code(mut self, remote_code: &str) -> Self {
        self.remote_code = Some(remote_code.to_owned());
        self
    }

    /// The host may have done it; nobody knows.
    pub fn outcome_unknown(&self) -> bool {
        self.code == "outcome_unknown"
    }
}

/// The live stream's connection (`PeerBotSessionStreamState`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RemoteBotStream {
    #[default]
    Waiting,
    Streaming,
    Gone,
}

/// A request the host must make for the follower.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteBotFollowerRequest {
    Subscribe,
    Unsubscribe {
        subscription_id: String,
    },
    /// `GET /bots/{botId}/session`.
    Read {
        request: u64,
    },
    /// `GET /bots/{botId}/session/entries?before=&limit=`.
    Older {
        request: u64,
        before: String,
        limit: Option<usize>,
    },
}

/// What Load older came to (`RemoteBotOlderOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteBotOlderOutcome {
    Loaded,
    /// The host is older than revision 67.
    Unsupported,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LoadingOlder {
    request: u64,
    epoch: String,
    history: u64,
}

/// What a re-read is waiting for: a page, or whether the host still has one kept entry.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RereadStep {
    Page { before: String, total: usize },
    Probe { id: String, cursor: String, total: usize },
}

/// Older entries kept across a snapshot, being read again (`rereadCarried`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reread {
    request: u64,
    step: RereadStep,
    history: u64,
    carried: usize,
    has_older: bool,
    older_cursor: Option<String>,
    kept: Vec<String>,
    span: usize,
    bound: usize,
    pages: Vec<RemoteBotSessionEntriesPage>,
    /// Entries read back, the snapshot's own included (a kept entry may have moved into it).
    seen: HashSet<String>,
    gone: HashSet<String>,
    probes: usize,
    /// The kept entry being read back to; while `bounded`, the oldest.
    target: String,
    bounded: bool,
}

/// `RemoteBotSessionFollower`, as a state machine.
#[derive(Debug, Clone, Default)]
pub struct RemoteBotSessionFollower {
    pub view: Option<RemoteBotSessionView>,
    /// The live stream's connection, for the "Reconnecting" line.
    pub stream: RemoteBotStream,
    /// The last read failed and nothing newer arrived; `reload` retries.
    pub failed: Option<String>,
    /// The host says this Bot is gone, or this Mac may no longer read it.
    pub gone: bool,
    started: bool,
    stopped: bool,
    subscription_id: Option<String>,
    subscribing: bool,
    saw_stream_state: bool,
    read_on_streaming: bool,
    last_request: u64,
    /// The read in flight: events wait for it, then apply on top of its answer.
    reading: Option<u64>,
    resync_pending: bool,
    buffered: Vec<RemoteBotSessionEvent>,
    loading_older: Option<LoadingOlder>,
    older_outcome: Option<RemoteBotOlderOutcome>,
    /// Bumped whenever the shown history is replaced. A page asked for before that belongs to
    /// history this Mac no longer shows, so it is never placed.
    history: u64,
    reread: Option<Reread>,
}

type Requests = Vec<RemoteBotFollowerRequest>;

impl RemoteBotSessionFollower {
    pub fn start(&mut self) -> Requests {
        if self.started || self.stopped {
            return Vec::new();
        }
        self.started = true;
        self.subscribing = true;
        self.saw_stream_state = false;
        self.read_on_streaming = true;
        vec![RemoteBotFollowerRequest::Subscribe]
    }

    pub fn stop(&mut self) -> Requests {
        if self.stopped {
            return Vec::new();
        }
        self.stopped = true;
        self.unsubscribe(None)
    }

    /// Reads the session again, keeping the current view until the answer arrives, and rejoins the
    /// stream if joining failed.
    pub fn reload(&mut self) -> Requests {
        if self.stopped {
            return Vec::new();
        }
        self.failed = None;
        let mut requests = Vec::new();
        if self.subscription_id.is_none() && !self.subscribing {
            self.subscribing = true;
            self.saw_stream_state = false;
            self.read_on_streaming = false;
            requests.push(RemoteBotFollowerRequest::Subscribe);
        }
        requests.push(self.read());
        requests
    }

    pub fn loading_older(&self) -> bool {
        self.loading_older.is_some()
    }

    /// Contract revision 67: asks for the page just older than the oldest entry shown, one at a time.
    pub fn load_older(&mut self) -> Requests {
        if self.stopped || self.loading_older.is_some() {
            return Vec::new();
        }
        let Some(view) = self.view.as_ref().filter(|view| view.has_older) else { return Vec::new() };
        let (Some(before), epoch) = (view.older_cursor.clone(), view.snapshot.epoch.clone()) else { return Vec::new() };
        let request = self.next_request();
        self.loading_older = Some(LoadingOlder { request, epoch, history: self.history });
        vec![RemoteBotFollowerRequest::Older { request, before, limit: None }]
    }

    /// What the last Load older came to, once.
    pub fn take_older_outcome(&mut self) -> Option<RemoteBotOlderOutcome> {
        self.older_outcome.take()
    }

    pub fn on_subscribed(&mut self, result: Result<(String, RemoteBotStream), String>) -> Requests {
        self.on_subscribed_with_failure(result.map(|(id, stream)| (id, stream, None)))
    }

    /// Handles a subscription reply carrying optional initial stream failure text (`#1160`).
    pub fn on_subscribed_with_failure(
        &mut self,
        result: Result<(String, RemoteBotStream, Option<String>), String>,
    ) -> Requests {
        self.subscribing = false;
        match result {
            Ok((subscription_id, _, _)) if self.stopped => self.unsubscribe(Some(subscription_id)),
            Ok((subscription_id, stream, failed)) => {
                self.subscription_id = Some(subscription_id);
                if !self.saw_stream_state || stream == RemoteBotStream::Gone {
                    self.stream = stream;
                    if stream == RemoteBotStream::Gone {
                        self.gone = true;
                    }
                }
                if let Some(message) = failed
                    && self.view.is_none()
                    && self.failed.is_none()
                    && !self.gone
                {
                    self.failed = Some(message);
                }
                if self.read_on_streaming
                    && stream == RemoteBotStream::Streaming
                    && self.view.is_none()
                    && !self.gone
                    && self.reading.is_none()
                {
                    return vec![self.read()];
                }
                Vec::new()
            }
            Err(message) => {
                if !self.stopped && self.view.is_none() {
                    self.failed = Some(message);
                }
                Vec::new()
            }
        }
    }

    pub fn on_read(&mut self, request: u64, result: Result<RemoteBotSessionWire, RemoteCallError>) -> Requests {
        if self.stopped || self.reading != Some(request) {
            return Vec::new();
        }
        self.reading = None;
        // Content this Mac could not read arrived while this read was out: it may be newer than
        // the answer, so read once more after taking this one.
        let again = std::mem::take(&mut self.resync_pending);
        let buffered = std::mem::take(&mut self.buffered);
        let mut requests = match result {
            Err(error) => {
                if error.code != "authentication_required" && matches!(error.status, Some(403 | 404)) {
                    self.gone = true;
                } else {
                    self.failed = Some(error.message);
                }
                Vec::new()
            }
            Ok(wire) => self.adopt(&wire, &buffered),
        };
        if again && self.reading.is_none() {
            requests.push(self.read());
        }
        requests
    }

    /// A page of older entries, for Load older or for a re-read.
    pub fn on_older(&mut self, request: u64, result: Result<RemoteBotSessionEntriesPage, RemoteCallError>) -> Requests {
        if let Some(loading) = self.loading_older.take_if(|loading| loading.request == request) {
            return self.on_loaded_older(&loading, result);
        }
        let Some(reread) = self.reread.take_if(|reread| reread.request == request) else { return Vec::new() };
        if self.stopped || reread.history != self.history || self.view.is_none() {
            return Vec::new();
        }
        self.advance(reread, result)
    }

    /// The stream's connection changed.
    pub fn on_stream(&mut self, stream: RemoteBotStream) {
        if self.stopped {
            return;
        }
        self.saw_stream_state = true;
        self.stream = stream;
        if stream == RemoteBotStream::Gone {
            // A gone stream has ended on the host's side; Try again must join a new one.
            self.subscription_id = None;
            self.gone = true;
        }
    }

    /// A stream open attempt failed (auth rejection, blocked host, or retryable refusal; `#1160`).
    pub fn on_stream_failed(&mut self, message: String) {
        if self.stopped {
            return;
        }
        if self.view.is_none() && !self.gone {
            self.failed = Some(message);
        }
    }

    /// Something this Mac cannot read arrived. A burst of them becomes one follow-up read.
    pub fn on_resync(&mut self) -> Requests {
        if self.stopped {
            return Vec::new();
        }
        if self.reading.is_some() {
            self.resync_pending = true;
            return Vec::new();
        }
        vec![self.read()]
    }

    pub fn on_event(&mut self, event: &RemoteBotSessionEvent) -> Requests {
        if self.stopped {
            return Vec::new();
        }
        if let RemoteBotEventKind::Snapshot(wire) = &event.kind {
            // A connection's opening snapshot supersedes any read still in flight.
            self.reading = None;
            self.resync_pending = false;
            self.buffered.clear();
            return self.adopt(wire, &[]);
        }
        if self.reading.is_some() {
            self.buffered.push(event.clone());
            return Vec::new();
        }
        // If a non-snapshot event arrives before we have any view, fetch the session.
        let Some(view) = &self.view else { return vec![self.read()] };
        match apply_remote_bot_session_event(view, event) {
            Some(next) => {
                self.view = Some(next);
                Vec::new()
            }
            None => vec![self.read()],
        }
    }

    fn next_request(&mut self) -> u64 {
        self.last_request += 1;
        self.last_request
    }

    fn read(&mut self) -> RemoteBotFollowerRequest {
        let request = self.next_request();
        self.reading = Some(request);
        self.buffered.clear();
        RemoteBotFollowerRequest::Read { request }
    }

    fn unsubscribe(&mut self, subscription_id: Option<String>) -> Requests {
        let id = subscription_id.or_else(|| self.subscription_id.take());
        id.map(|subscription_id| RemoteBotFollowerRequest::Unsubscribe { subscription_id }).into_iter().collect()
    }

    /// Shows a fresh session, with what is already loaded before it kept until it is read again.
    fn adopt(&mut self, wire: &RemoteBotSessionWire, buffered: &[RemoteBotSessionEvent]) -> Requests {
        let fresh = remote_bot_session_view(wire);
        let (own, has_older, older_cursor) =
            (fresh.snapshot.entries.len(), fresh.has_older, fresh.older_cursor.clone());
        let mut seen: HashSet<String> = fresh.snapshot.entries.iter().map(|entry| entry.id().to_owned()).collect();
        let mut view = carry_older_remote_bot_entries(self.view.as_ref(), fresh);
        let carried = view.snapshot.entries.len() - own;
        for event in buffered {
            match apply_remote_bot_session_event(&view, event) {
                Some(next) => view = next,
                None => return vec![self.read()],
            }
        }
        self.history += 1;
        self.failed = None;
        self.gone = false;
        self.reread = None;
        let kept: Vec<String> = view.snapshot.entries[..carried].iter().map(|entry| entry.id().to_owned()).collect();
        let before = view.snapshot.entries.get(carried).map(|entry| entry.id().to_owned());
        // The host entries the kept part spans, as far as this Mac can count them, and a slack of
        // the kept count for entries it couldn't see.
        let span = view.older_host_span.max(carried);
        self.view = Some(view);
        let (Some(target), Some(before)) = (kept.first().cloned(), before) else { return Vec::new() };
        seen.shrink_to_fit();
        let request = self.next_request();
        self.reread = Some(Reread {
            request,
            step: RereadStep::Page { before: before.clone(), total: 0 },
            history: self.history,
            carried,
            has_older,
            older_cursor,
            kept,
            span,
            bound: span + carried,
            pages: Vec::new(),
            seen,
            gone: HashSet::new(),
            probes: 0,
            target,
            bounded: true,
        });
        vec![RemoteBotFollowerRequest::Older { request, before, limit: Some(span.clamp(1, OLDER_PAGE_MAX)) }]
    }

    fn on_loaded_older(
        &mut self,
        loading: &LoadingOlder,
        result: Result<RemoteBotSessionEntriesPage, RemoteCallError>,
    ) -> Requests {
        if self.stopped {
            return Vec::new();
        }
        let (outcome, requests) = match result {
            // Older hosts have no such route.
            Err(error) if error.status == Some(404) => (RemoteBotOlderOutcome::Unsupported, Vec::new()),
            // The session moved on (a new epoch, a rewrite): read it again.
            Err(error) if error.status == Some(409) => (RemoteBotOlderOutcome::Loaded, self.reload()),
            Err(error) => (RemoteBotOlderOutcome::Failed(error.message), Vec::new()),
            // The history changed while the page was out; the button reads the new history.
            Ok(_) if loading.history != self.history => (RemoteBotOlderOutcome::Loaded, Vec::new()),
            Ok(page) => {
                let current = self
                    .view
                    .as_ref()
                    .filter(|view| view.snapshot.epoch == loading.epoch && page.epoch == loading.epoch);
                match current {
                    Some(view) => {
                        self.view = Some(with_older_remote_bot_entries(view, &page));
                        (RemoteBotOlderOutcome::Loaded, Vec::new())
                    }
                    None => (RemoteBotOlderOutcome::Loaded, self.reload()),
                }
            }
        };
        self.older_outcome = Some(outcome);
        requests
    }

    /// Takes one answer of a re-read and goes on. The host may have rewritten history inside the
    /// same epoch, so reading goes back to the oldest kept entry within the host entries the kept
    /// ones spanned, plus a slack. Then any kept entry still not read is asked about, at most
    /// `KEPT_PROBE_MAX` in all: reading goes on to each one the host still has. If the questions
    /// run out with kept entries still unaccounted for, the loaded part is dropped instead. A read
    /// that fails keeps the pages already read, or drops the kept entries if none was.
    fn advance(
        &mut self,
        mut reread: Reread,
        result: Result<RemoteBotSessionEntriesPage, RemoteCallError>,
    ) -> Requests {
        match reread.step.clone() {
            RereadStep::Page { before, total } => {
                let Ok(page) = result else { return self.settle(reread) };
                reread.seen.extend(page.entries.iter().map(|entry| entry.id().to_owned()));
                // Counted in the host's entries, drawn or not, as the kept span was.
                let after = total + page.host_count.unwrap_or(page.entries.len());
                let cursor = page.older_cursor.clone().or_else(|| page.entries.first().map(|e| e.id().to_owned()));
                let has_older = page.has_older;
                reread.pages.push(page);
                let Some(cursor) = cursor.filter(|cursor| has_older && *cursor != before) else {
                    return self.settle(reread);
                };
                if reread.seen.contains(&reread.target) || (reread.bounded && after >= reread.bound) {
                    return self.probe(reread, cursor, after);
                }
                self.next_page(reread, cursor, after)
            }
            RereadStep::Probe { id, cursor, total } => match result {
                Ok(_) => {
                    reread.target = id;
                    reread.bounded = false;
                    self.next_page(reread, cursor, total)
                }
                // The host answers `operation_stale` when it no longer has the entry.
                Err(error) if error.remote_code.as_deref() == Some("operation_stale") => {
                    reread.gone.insert(id);
                    self.probe(reread, cursor, total)
                }
                Err(_) => self.settle(reread),
            },
        }
    }

    fn next_page(&mut self, mut reread: Reread, before: String, total: usize) -> Requests {
        let want = if !reread.bounded {
            OLDER_PAGE_MAX
        } else if total < reread.span {
            reread.span - total
        } else {
            reread.bound.saturating_sub(total)
        };
        let request = self.next_request();
        reread.request = request;
        reread.step = RereadStep::Page { before: before.clone(), total };
        self.reread = Some(reread);
        vec![RemoteBotFollowerRequest::Older { request, before, limit: Some(want.clamp(1, OLDER_PAGE_MAX)) }]
    }

    /// Asks for one entry before the next kept entry not yet read.
    fn probe(&mut self, mut reread: Reread, cursor: String, total: usize) -> Requests {
        let left = reread.kept.iter().find(|id| !reread.seen.contains(*id) && !reread.gone.contains(*id)).cloned();
        let Some(id) = left else { return self.settle(reread) };
        if reread.probes >= KEPT_PROBE_MAX {
            // Out of questions: the loaded part is dropped rather than guessed at.
            reread.pages.clear();
            return self.settle(reread);
        }
        reread.probes += 1;
        let request = self.next_request();
        reread.request = request;
        reread.step = RereadStep::Probe { id: id.clone(), cursor, total };
        self.reread = Some(reread);
        vec![RemoteBotFollowerRequest::Older { request, before: id, limit: Some(1) }]
    }

    fn settle(&mut self, reread: Reread) -> Requests {
        if let Some(view) = &self.view {
            self.history += 1;
            self.view = Some(with_reread_older_remote_bot_entries(
                view,
                reread.carried,
                reread.has_older,
                reread.older_cursor,
                Some(&reread.pages),
            ));
        }
        Vec::new()
    }
}
