//! 1:1 Rust port of `renderer/lib/hosts/remote-queue-fence.ts`.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

/// A run this Mac never hears about must not hold the queue for good.
pub const REMOTE_QUEUE_FENCE_STALL_MS: i64 = 120_000;

/// `RemoteQueueFence`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteQueueFence {
    pub run_id: Option<String>,
    pub since: i64,
}

/// Minimal run view inspected by `remote_queue_fence_holds`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteQueueFenceRun {
    pub run_id: Option<String>,
    pub ended: bool,
}

/// `RemoteQueueFenceView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteQueueFenceView {
    pub run: Option<RemoteQueueFenceRun>,
    pub host_run_state: Option<String>,
    pub now: i64,
}

fn is_settled_run_state(state: &str) -> bool {
    matches!(state, "done" | "failed" | "cancelled")
}

/// `remoteQueueFenceHolds`.
pub fn remote_queue_fence_holds(fence: Option<&RemoteQueueFence>, view: &RemoteQueueFenceView) -> bool {
    let Some(fence) = fence else {
        return false;
    };
    if view.now - fence.since >= REMOTE_QUEUE_FENCE_STALL_MS {
        return false;
    }
    let Some(fence_run_id) = fence.run_id.as_deref() else {
        return true;
    };
    if let Some(state) = view.host_run_state.as_deref()
        && is_settled_run_state(state)
    {
        return false;
    }
    !(view.run.as_ref().is_some_and(|r| r.run_id.as_deref() == Some(fence_run_id) && r.ended))
}

type FenceListenerList = Vec<(u64, Arc<dyn Fn() + Send + Sync>)>;

/// Store holding per-chat remote queue fences (outlives panes).
#[derive(Default)]
pub struct RemoteQueueFenceStore {
    fences: Mutex<BTreeMap<String, RemoteQueueFence>>,
    listeners: Mutex<FenceListenerList>,
    next_id: Mutex<u64>,
}

impl RemoteQueueFenceStore {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn get(&self, key: &str) -> Option<RemoteQueueFence> {
        self.fences.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(key).cloned()
    }

    pub fn set(&self, key: &str, fence: Option<RemoteQueueFence>) {
        {
            let mut map = self.fences.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match fence {
                Some(f) => {
                    map.insert(key.to_owned(), f);
                }
                None => {
                    map.remove(key);
                }
            }
        }
        let listeners: Vec<_> = self
            .listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(_, f)| Arc::clone(f))
            .collect();
        for l in listeners {
            l();
        }
    }

    pub fn subscribe(self: &Arc<Self>, listener: Arc<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send + Sync> {
        let id = {
            let mut n = self.next_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = *n;
            *n += 1;
            id
        };
        self.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((id, listener));
        let store = Arc::clone(self);
        Box::new(move || {
            store
                .listeners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|(entry_id, _)| *entry_id != id);
        })
    }

    /// `sendFencedTurn`: starts a turn and fences the chat's queue on its run.
    pub async fn send_fenced_turn<F, Fut, E>(&self, key: Option<&str>, send: F, now: impl Fn() -> i64) -> Result<(), E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Option<String>, E>>,
    {
        let pending = key.map(|_| RemoteQueueFence { run_id: None, since: now() });
        let previous = key.and_then(|k| self.get(k));
        if let (Some(k), Some(p)) = (key, &pending) {
            self.set(k, Some(p.clone()));
        }
        let release = || {
            if let (Some(k), Some(p)) = (key, &pending)
                && self.get(k).as_ref() == Some(p)
            {
                self.set(k, previous.clone());
            }
        };
        let receipt = match send().await {
            Ok(r) => r,
            Err(err) => {
                release();
                return Err(err);
            }
        };
        let Some(stream_id) = receipt else {
            release();
            return Ok(());
        };
        if let Some(k) = key {
            self.set(k, Some(RemoteQueueFence { run_id: Some(stream_id), since: now() }));
        }
        Ok(())
    }
}
