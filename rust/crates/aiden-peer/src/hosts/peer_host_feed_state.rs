//! 1:1 Rust port of `renderer/lib/hosts/peer-host-feed-state.ts`.

use std::sync::{Arc, Mutex};

use aiden_json::Value;
use indexmap::IndexMap;

use crate::types::{PeerHostFeedChange, PeerHostFeedMessage, PeerHostFeedSnapshot, PeerHostStatus, PeerRunState};

/// Messages held for one host before the batch gives up and reads a fresh snapshot instead.
pub const PEER_FEED_BATCH_MAX_MESSAGES: usize = 512;

/// Result of applying feed message(s) to a snapshot.
#[derive(Debug, Clone, PartialEq)]
pub enum FeedApplyOutcome {
    Snapshot(PeerHostFeedSnapshot),
    Resync,
}

fn row_id(row: &Value) -> Option<&str> {
    row.get("id").and_then(Value::as_str)
}

fn upsert(rows: &[Value], row: Value) -> Vec<Value> {
    let target = row_id(&row);
    let mut next = rows.to_vec();
    if let Some(id) = target
        && let Some(idx) = next.iter().position(|c| row_id(c) == Some(id))
    {
        next[idx] = row;
        return next;
    }
    next.push(row);
    next
}

fn without(rows: &[Value], id: &str) -> Vec<Value> {
    rows.iter().filter(|c| row_id(c) != Some(id)).cloned().collect()
}

fn with_run(runs: &[PeerRunState], run: PeerRunState) -> Vec<PeerRunState> {
    let mut next: Vec<PeerRunState> = runs.iter().filter(|c| c.run_id != run.run_id).cloned().collect();
    next.push(run);
    next
}

/// `applyPeerHostFeedMessage`.
pub fn apply_peer_host_feed_message(
    snapshot: &PeerHostFeedSnapshot,
    message: &PeerHostFeedMessage,
) -> FeedApplyOutcome {
    if message.host_id != snapshot.host_id {
        return FeedApplyOutcome::Snapshot(snapshot.clone());
    }
    match &message.change {
        PeerHostFeedChange::Reset { summaries, workspaces, bots, runs } => {
            FeedApplyOutcome::Snapshot(PeerHostFeedSnapshot {
                host_id: snapshot.host_id.clone(),
                epoch: message.epoch.clone(),
                sequence: message.sequence,
                stale: snapshot.stale,
                summaries: summaries.clone(),
                workspaces: workspaces.clone(),
                bots: bots.clone(),
                runs: runs.clone(),
            })
        }
        PeerHostFeedChange::Stale { stale } => {
            let mut next = snapshot.clone();
            next.stale = *stale;
            FeedApplyOutcome::Snapshot(next)
        }
        other => {
            if message.epoch != snapshot.epoch {
                return FeedApplyOutcome::Resync;
            }
            if message.sequence < snapshot.sequence {
                return FeedApplyOutcome::Snapshot(snapshot.clone());
            }
            let mut next = snapshot.clone();
            next.sequence = message.sequence;
            match other {
                PeerHostFeedChange::ChatUpsert { row } => next.summaries = upsert(&snapshot.summaries, row.clone()),
                PeerHostFeedChange::WorkspaceUpsert { row } => {
                    next.workspaces = upsert(&snapshot.workspaces, row.clone());
                }
                PeerHostFeedChange::BotUpsert { row } => next.bots = upsert(&snapshot.bots, row.clone()),
                PeerHostFeedChange::ChatRemove { id } => {
                    next.summaries = without(&snapshot.summaries, id);
                    next.runs = snapshot.runs.iter().filter(|r| r.chat_id != *id).cloned().collect();
                }
                PeerHostFeedChange::WorkspaceRemove { id } => next.workspaces = without(&snapshot.workspaces, id),
                PeerHostFeedChange::BotRemove { id } => next.bots = without(&snapshot.bots, id),
                PeerHostFeedChange::RunState { run } => next.runs = with_run(&snapshot.runs, run.clone()),
                PeerHostFeedChange::Reset { .. } | PeerHostFeedChange::Stale { .. } => unreachable!(),
            }
            FeedApplyOutcome::Snapshot(next)
        }
    }
}

/// `replayPeerHostFeedMessages`.
pub fn replay_peer_host_feed_messages(
    snapshot: &PeerHostFeedSnapshot,
    messages: &[PeerHostFeedMessage],
) -> FeedApplyOutcome {
    let mut current = snapshot.clone();
    for message in messages {
        match apply_peer_host_feed_message(&current, message) {
            FeedApplyOutcome::Resync => return FeedApplyOutcome::Resync,
            FeedApplyOutcome::Snapshot(next) => current = next,
        }
    }
    FeedApplyOutcome::Snapshot(current)
}

/// `PeerHostFeedBatchTarget`.
pub trait PeerHostFeedBatchTarget: Send + Sync {
    fn read(&self, host_id: &str) -> Option<PeerHostFeedSnapshot>;
    fn write(&self, host_id: &str, snapshot: PeerHostFeedSnapshot);
    fn resync(&self, host_id: &str);
}

enum HeldHost {
    Messages(Vec<PeerHostFeedMessage>),
    Resync,
}

struct BatcherInner {
    held: IndexMap<String, HeldHost>,
    scheduled: bool,
    cancel: Option<Box<dyn FnOnce() + Send + Sync>>,
}

/// Scheduler callback returning a cancellation closure.
pub type FrameScheduleFn =
    Arc<dyn Fn(Box<dyn FnOnce() + Send + Sync>) -> Box<dyn FnOnce() + Send + Sync> + Send + Sync>;

/// `PeerHostFeedBatcher`.
pub struct PeerHostFeedBatcher {
    schedule: FrameScheduleFn,
    target: Arc<dyn PeerHostFeedBatchTarget>,
    inner: Mutex<BatcherInner>,
}

impl PeerHostFeedBatcher {
    pub fn new(schedule: FrameScheduleFn, target: Arc<dyn PeerHostFeedBatchTarget>) -> Arc<Self> {
        Arc::new(Self {
            schedule,
            target,
            inner: Mutex::new(BatcherInner { held: IndexMap::new(), scheduled: false, cancel: None }),
        })
    }

    pub fn push(self: &Arc<Self>, message: PeerHostFeedMessage) {
        let should_schedule = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let host_id = message.host_id.clone();
            match inner.held.get_mut(&host_id) {
                Some(HeldHost::Resync) => return,
                Some(HeldHost::Messages(list)) => {
                    if list.len() >= PEER_FEED_BATCH_MAX_MESSAGES {
                        inner.held.insert(host_id, HeldHost::Resync);
                    } else {
                        list.push(message);
                    }
                }
                None => {
                    inner.held.insert(host_id, HeldHost::Messages(vec![message]));
                }
            }
            if inner.scheduled {
                false
            } else {
                inner.scheduled = true;
                true
            }
        };
        if should_schedule {
            let this = Arc::clone(self);
            let cancel_frame = (self.schedule)(Box::new(move || this.flush()));
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if inner.scheduled {
                inner.cancel = Some(cancel_frame);
            }
        }
    }

    pub fn flush(&self) {
        let batch: Vec<(String, HeldHost)> = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            inner.scheduled = false;
            inner.cancel = None;
            inner.held.drain(..).collect()
        };
        for (host_id, held) in batch {
            let Some(current) = self.target.read(&host_id) else {
                continue;
            };
            match held {
                HeldHost::Resync => self.target.resync(&host_id),
                HeldHost::Messages(messages) => {
                    let mut next = current.clone();
                    let mut behind = false;
                    for message in &messages {
                        match apply_peer_host_feed_message(&next, message) {
                            FeedApplyOutcome::Resync => {
                                behind = true;
                            }
                            FeedApplyOutcome::Snapshot(applied) => {
                                if matches!(message.change, PeerHostFeedChange::Reset { .. }) {
                                    behind = false;
                                }
                                next = applied;
                            }
                        }
                    }
                    if behind {
                        self.target.resync(&host_id);
                    } else if next != current {
                        self.target.write(&host_id, next);
                    }
                }
            }
        }
    }

    pub fn dispose(&self) {
        let cancel = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            inner.scheduled = false;
            inner.held.clear();
            inner.cancel.take()
        };
        if let Some(c) = cancel {
            c();
        }
    }
}

/// `mergePeerHostStatuses`: keeps the newest status per host by generation.
pub fn merge_peer_host_statuses(
    current: Option<&[PeerHostStatus]>,
    incoming: &[PeerHostStatus],
    complete: bool,
) -> Vec<PeerHostStatus> {
    let mut known: IndexMap<String, PeerHostStatus> = IndexMap::new();
    if let Some(cur) = current {
        for status in cur {
            known.insert(status.host_id.clone(), status.clone());
        }
    }
    let mut by_host: IndexMap<String, PeerHostStatus> = if complete { IndexMap::new() } else { known.clone() };
    for status in incoming {
        let chosen = match known.get(&status.host_id) {
            Some(prev) if prev.generation > status.generation => prev.clone(),
            _ => status.clone(),
        };
        by_host.insert(status.host_id.clone(), chosen);
    }
    by_host.into_values().collect()
}

/// `PeerHostStatusSync`: holds broadcasts received before the first complete read lands.
pub struct PeerHostStatusSync {
    cached: Mutex<Option<Vec<PeerHostStatus>>>,
    early: Mutex<Vec<PeerHostStatus>>,
}

impl Default for PeerHostStatusSync {
    fn default() -> Self {
        Self::new()
    }
}

impl PeerHostStatusSync {
    pub fn new() -> Self {
        Self { cached: Mutex::new(None), early: Mutex::new(Vec::new()) }
    }

    pub fn cached(&self) -> Option<Vec<PeerHostStatus>> {
        self.cached.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn receive(&self, status: PeerHostStatus) {
        let mut cached = self.cached.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if cached.is_none() {
            self.early.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(status);
            return;
        }
        let next = merge_peer_host_statuses(cached.as_deref(), &[status], false);
        *cached = Some(next);
    }

    pub async fn read<F, Fut>(&self, read_all: F) -> Result<Vec<PeerHostStatus>, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<Vec<PeerHostStatus>, String>>,
    {
        let incoming = read_all().await?;
        let mut cached = self.cached.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let early: Vec<PeerHostStatus> =
            std::mem::take(&mut *self.early.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        let first_pass = merge_peer_host_statuses(cached.as_deref(), &incoming, true);
        let merged = merge_peer_host_statuses(Some(&first_pass), &early, false);
        *cached = Some(merged.clone());
        Ok(merged)
    }
}
