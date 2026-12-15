//! The Bot memory service: one place that reads, writes and announces a Bot's memory:
//! `main/services/bot-memory/service.ts`.
//!
//! - `view` / `edit`: the person's Profile → Memory.
//! - `apply`: the Bot's own `bot_memory` batches (and the add-only review and compaction flush).
//! - `snapshot`: the memory the prompt shows, cached per Bot and re-read only when stale.
//! - `onChanged`: every successful write, whoever made it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use super::prompt::{BotMemoryRemovals, bot_memory_removals, render_bot_memory_removals};
use super::store::{
    BotMemoryApplyOptions, BotMemoryApplyResult, BotMemoryEditOutcome, BotMemoryOperation, BotMemoryStore,
    LoadedBotMemory, memory_view,
};
use super::types::{
    BotMemoryChangedEvent, BotMemoryEditInput, BotMemoryEditResult, BotMemoryError, BotMemoryTarget, BotMemoryView,
};

/// The memory access review, recall and the tool need (`Pick<BotMemoryRuntime, "apply" | "view">`).
pub trait BotMemoryAccess: Send + Sync {
    /// Read the person-facing view.
    fn view(&self, bot_id: &str) -> Result<BotMemoryView, BotMemoryError>;
    /// The Bot's own batch.
    fn apply(
        &self,
        bot_id: &str,
        target: BotMemoryTarget,
        operations: &[BotMemoryOperation],
        options: &BotMemoryApplyOptions,
    ) -> Result<BotMemoryApplyResult, BotMemoryError>;
}

/// `BotMemoryService`: what Remote and IPC use.
pub trait BotMemoryService: Send + Sync {
    /// The person-facing view.
    fn view(&self, bot_id: &str) -> Result<BotMemoryView, BotMemoryError>;
    /// A person's edit.
    fn edit(&self, input: &BotMemoryEditInput) -> Result<BotMemoryEditResult, BotMemoryError>;
    /// Listen for every successful write; returns a listener id.
    fn on_changed(&self, listener: Arc<dyn Fn(BotMemoryChangedEvent) + Send + Sync>) -> usize;
    /// Stop a listener.
    fn off_changed(&self, listener_id: usize);
}

/// `BotMemoryRuntime`.
pub trait BotMemoryRuntime: BotMemoryService {
    /// The Bot's own batch.
    fn apply(
        &self,
        bot_id: &str,
        target: BotMemoryTarget,
        operations: &[BotMemoryOperation],
        options: &BotMemoryApplyOptions,
    ) -> Result<BotMemoryApplyResult, BotMemoryError>;
    /// What the prompt shows: frozen until the next session open or compaction.
    fn snapshot(&self, bot_id: &str) -> Result<LoadedBotMemory, BotMemoryError>;
    /// What the person removed since a snapshot this process showed the Bot, returned once.
    fn take_edits(&self, bot_id: &str) -> String;
    /// A harness opened for this Bot: the next prompt re-reads memory.
    fn begin_session(&self, bot_id: &str);
    /// The next prompt re-reads memory.
    fn mark_stale(&self, bot_id: &str);
    /// The Bot is being deleted: drop its cache and refuse later writes.
    fn forget_bot(&self, bot_id: &str);
    /// Wrap one store as a memory access view.
    fn as_access(self: Arc<Self>) -> Arc<dyn BotMemoryAccess>;
}

/// The `onReport` hook.
pub type MemoryReportFn = Arc<dyn Fn(&str, &BotMemoryError) + Send + Sync>;

struct ServiceState {
    snapshots: HashMap<String, LoadedBotMemory>,
    stale: HashSet<String>,
    removals: HashMap<String, BotMemoryRemovals>,
    listeners: HashMap<usize, Arc<dyn Fn(BotMemoryChangedEvent) + Send + Sync>>,
    next_listener: usize,
}

/// The memory service implementation (`createBotMemoryService`).
pub struct BotMemoryServiceImpl {
    store: Arc<dyn BotMemoryStore>,
    on_report: Option<MemoryReportFn>,
    state: Mutex<ServiceState>,
}

impl std::fmt::Debug for BotMemoryServiceImpl {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("BotMemoryServiceImpl").finish_non_exhaustive()
    }
}

fn lock<Guard>(mutex: &Mutex<Guard>) -> MutexGuard<'_, Guard> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `createBotMemoryService`.
pub fn create_bot_memory_service(store: Arc<dyn BotMemoryStore>) -> Arc<dyn BotMemoryRuntime> {
    create_bot_memory_service_with_report(store, None)
}

/// `createBotMemoryService` with an `onReport` listener hook.
pub fn create_bot_memory_service_with_report(
    store: Arc<dyn BotMemoryStore>,
    on_report: Option<MemoryReportFn>,
) -> Arc<dyn BotMemoryRuntime> {
    Arc::new(BotMemoryServiceImpl {
        store,
        on_report,
        state: Mutex::new(ServiceState {
            snapshots: HashMap::new(),
            stale: HashSet::new(),
            removals: HashMap::new(),
            listeners: HashMap::new(),
            next_listener: 1,
        }),
    })
}

impl BotMemoryServiceImpl {
    fn announce(&self, loaded: &LoadedBotMemory) {
        let event = BotMemoryChangedEvent { bot_id: loaded.bot_id.clone(), revision: loaded.revision.clone() };
        let listeners: Vec<Arc<dyn Fn(BotMemoryChangedEvent) + Send + Sync>> =
            lock(&self.state).listeners.values().cloned().collect();
        for listener in listeners {
            if let Err(_payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(event.clone())))
                && let Some(report) = &self.on_report
            {
                report(&loaded.bot_id, &BotMemoryError::Store("Memory listener failed.".to_owned()));
            }
        }
    }
}

impl BotMemoryAccess for BotMemoryServiceImpl {
    fn view(&self, bot_id: &str) -> Result<BotMemoryView, BotMemoryError> {
        Ok(memory_view(&self.store.load(bot_id)?))
    }

    fn apply(
        &self,
        bot_id: &str,
        target: BotMemoryTarget,
        operations: &[BotMemoryOperation],
        options: &BotMemoryApplyOptions,
    ) -> Result<BotMemoryApplyResult, BotMemoryError> {
        let result = self.store.apply(bot_id, target, operations, options)?;
        if result.ok && result.changed > 0 {
            self.announce(&result.loaded);
        }
        Ok(result)
    }
}

impl BotMemoryService for BotMemoryServiceImpl {
    fn view(&self, bot_id: &str) -> Result<BotMemoryView, BotMemoryError> {
        BotMemoryAccess::view(self, bot_id)
    }

    fn edit(&self, input: &BotMemoryEditInput) -> Result<BotMemoryEditResult, BotMemoryError> {
        let outcome: BotMemoryEditOutcome = self.store.edit(&input.bot_id, &input.edit)?;
        if !outcome.ok {
            return Ok(BotMemoryEditResult {
                ok: false,
                code: outcome.code,
                message: outcome.message,
                view: memory_view(&outcome.loaded),
            });
        }
        if outcome.changed {
            let removed = outcome
                .previous
                .as_ref()
                .map(|previous| bot_memory_removals(previous, &outcome.loaded))
                .unwrap_or_default();
            let mut state = lock(&self.state);
            state.stale.insert(input.bot_id.clone());
            if state.snapshots.contains_key(&input.bot_id) && !removed.is_empty() {
                let told = state.removals.entry(input.bot_id.clone()).or_default();
                told.memory += removed.memory;
                told.user += removed.user;
            }
            drop(state);
            self.announce(&outcome.loaded);
        }
        Ok(BotMemoryEditResult { ok: true, code: None, message: None, view: memory_view(&outcome.loaded) })
    }

    fn on_changed(&self, listener: Arc<dyn Fn(BotMemoryChangedEvent) + Send + Sync>) -> usize {
        let mut state = lock(&self.state);
        let id = state.next_listener;
        state.next_listener += 1;
        state.listeners.insert(id, listener);
        id
    }

    fn off_changed(&self, listener_id: usize) {
        lock(&self.state).listeners.remove(&listener_id);
    }
}

impl BotMemoryRuntime for BotMemoryServiceImpl {
    fn apply(
        &self,
        bot_id: &str,
        target: BotMemoryTarget,
        operations: &[BotMemoryOperation],
        options: &BotMemoryApplyOptions,
    ) -> Result<BotMemoryApplyResult, BotMemoryError> {
        BotMemoryAccess::apply(self, bot_id, target, operations, options)
    }

    fn snapshot(&self, bot_id: &str) -> Result<LoadedBotMemory, BotMemoryError> {
        {
            let state = lock(&self.state);
            if let Some(cached) = state.snapshots.get(bot_id)
                && !state.stale.contains(bot_id)
            {
                return Ok(cached.clone());
            }
        }
        let loaded = self.store.load(bot_id)?;
        let mut state = lock(&self.state);
        state.stale.remove(bot_id);
        state.snapshots.insert(bot_id.to_owned(), loaded.clone());
        Ok(loaded)
    }

    fn take_edits(&self, bot_id: &str) -> String {
        let removed = lock(&self.state).removals.remove(bot_id);
        removed.map(|removals| render_bot_memory_removals(&removals)).unwrap_or_default()
    }

    fn begin_session(&self, bot_id: &str) {
        self.mark_stale(bot_id);
    }

    fn mark_stale(&self, bot_id: &str) {
        lock(&self.state).stale.insert(bot_id.to_owned());
    }

    fn forget_bot(&self, bot_id: &str) {
        self.store.forget_bot(bot_id);
        let mut state = lock(&self.state);
        state.snapshots.remove(bot_id);
        state.stale.remove(bot_id);
        state.removals.remove(bot_id);
    }

    fn as_access(self: Arc<Self>) -> Arc<dyn BotMemoryAccess> {
        self
    }
}
