//! Saving the streams: a change that matters is written at once, running text after a short wait,
//! and one write at a time.

use std::sync::Arc;

use super::{DEFAULT_PERSIST_COALESCE_MS, Shared, State, StreamService, lock, stream_snapshot, turn_index_values};
use crate::error::HostResult;
use crate::streams::journal::{JournalWrite, snapshot_value};
use crate::util::BoxFut;

impl Shared {
    pub(super) fn runtime(&self) -> Option<tokio::runtime::Handle> {
        tokio::runtime::Handle::try_current().ok().or_else(|| self.runtime.clone())
    }

    fn journal_write(state: &State) -> (JournalWrite, String) {
        let mut live = Vec::new();
        let mut archive = Vec::new();
        let mut keys = Vec::new();
        for stream in state.streams.values() {
            if stream.state.is_terminal() {
                keys.push(format!(
                    "{}:{}:{}:{}:{}:{}",
                    stream.stream_id,
                    stream.state.as_str(),
                    stream.updated_at,
                    stream.events.len(),
                    stream.events.front().map_or(0, |e| e.sequence),
                    stream.last_sequence()
                ));
                archive.push(stream_snapshot(stream));
            } else {
                live.push(stream_snapshot(stream));
            }
        }
        let key = keys.join("|");
        let archive = (state.archive_key.as_deref() != Some(key.as_str())).then(|| snapshot_value(archive, Vec::new()));
        (JournalWrite { live: snapshot_value(live, turn_index_values(state)), archive }, key)
    }

    pub(super) fn persist(this: &Arc<Self>) {
        let Some(persist) = this.options.persist.clone() else { return };
        {
            let mut state = lock(this);
            // The write below holds what the timer was waiting to save.
            state.persist_timer = None;
            state.persist_dirty = true;
            if state.persist_running {
                return;
            }
            state.persist_running = true;
        }
        let Some(handle) = this.runtime() else {
            lock(this).persist_running = false;
            return;
        };
        let shared = Arc::clone(this);
        handle.spawn(async move {
            loop {
                let (write, key) = {
                    let mut state = lock(&shared);
                    if !state.persist_dirty {
                        state.persist_running = false;
                        break;
                    }
                    state.persist_dirty = false;
                    Self::journal_write(&state)
                };
                match persist(write).await {
                    Ok(()) => {
                        let mut state = lock(&shared);
                        state.archive_key = Some(key);
                        state.persistence_error = None;
                    }
                    // A change that came in meanwhile gets a write of its own; without one the loop
                    // ends here, and the next change tries again.
                    Err(error) => {
                        lock(&shared).persistence_error = Some(error.clone());
                        if let Some(report) = &shared.options.on_persistence_error {
                            report(&error);
                        }
                    }
                }
            }
            shared.idle.send_modify(|v| *v += 1);
        });
    }

    /// `liveCoalesceDelayMs()`: the whole live file is rewritten each time, so the more text the
    /// running replies hold, the longer the next write waits.
    fn live_coalesce_delay_ms(&self, state: &State) -> i64 {
        if let Some(chosen) = self.options.persist_coalesce_ms {
            return chosen;
        }
        let live = state.streams.values().filter(|stream| !stream.state.is_terminal());
        match live.map(|stream| stream.event_bytes).sum::<usize>() {
            1_048_576.. => DEFAULT_PERSIST_COALESCE_MS * 4,
            262_144.. => DEFAULT_PERSIST_COALESCE_MS * 2,
            _ => DEFAULT_PERSIST_COALESCE_MS,
        }
    }

    pub(super) fn schedule_persist(this: &Arc<Self>) {
        if this.options.persist.is_none() {
            return;
        }
        let (timer, delay) = {
            let mut state = lock(this);
            if state.persist_timer.is_some() {
                return;
            }
            state.persist_timers += 1;
            state.persist_timer = Some(state.persist_timers);
            (state.persist_timer, this.live_coalesce_delay_ms(&state))
        };
        let Some(handle) = this.runtime() else { return };
        let weak = Arc::downgrade(this);
        let delay = u64::try_from(delay).unwrap_or(0);
        handle.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            // A write that came first ended this wait; a later one has its own timer.
            if let Some(shared) = weak.upgrade()
                && lock(&shared).persist_timer == timer
            {
                Self::persist(&shared);
            }
        });
    }
}

impl StreamService {
    /// `settlePersistence()`: flushes pending writes and surfaces the last persistence error.
    pub async fn settle_persistence(&self) -> HostResult<()> {
        let mut idle = self.shared.idle.subscribe();
        loop {
            let (busy, waiting) = {
                let state = lock(&self.shared);
                // A change nobody is writing yet: its timer is pending, or no runtime was there.
                (
                    state.persist_running,
                    state.persist_timer.is_some() || (state.persist_dirty && !state.persist_running),
                )
            };
            if waiting && self.shared.runtime().is_some() {
                Shared::persist(&self.shared);
                continue;
            }
            if !busy {
                break;
            }
            if idle.changed().await.is_err() {
                break;
            }
        }
        match lock(&self.shared).persistence_error.clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// [`Self::settle_persistence`] for a host that is stopping: a journal that could not be
    /// written is reported, and the host still stops.
    pub fn save_before_stop(&self) -> BoxFut<'static, ()> {
        let streams = self.clone();
        Box::pin(async move {
            if let Err(error) = streams.settle_persistence().await {
                eprintln!("aiden: the Remote stream journal was not saved: {error}");
            }
        })
    }
}
