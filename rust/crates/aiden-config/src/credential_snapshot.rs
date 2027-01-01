//! `main/services/portable-credential-snapshot.ts`: the portable credential snapshot listener and
//! the serialized "mutate the portable config, then reconcile" bracket.
//!
//! The app installs one listener (TS `main/index.ts`: the last-safe snapshot reload's
//! `syncCurrent`, which reconciles provider and MCP credentials against the new config). Every
//! app-authored portable config mutation runs through [`PortableCredentialSnapshot::mutate_and_sync`]:
//! the listener seeds the baseline first, the mutation runs, and the listener reconciles the exact
//! transition afterwards. TS keeps this as module state; here it is one shared instance.

use std::sync::{Arc, PoisonError, RwLock};

use aiden_fs::SerialQueue;

/// A snapshot listener failure, which fails the mutation it brackets.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct CredentialSnapshotError(pub String);

/// `SnapshotListener`.
pub type SnapshotListener = Arc<dyn Fn() -> Result<(), CredentialSnapshotError> + Send + Sync>;

/// Reads `config.json` from disk again; whether it changed.
pub type SnapshotReload = Arc<dyn Fn() -> Result<bool, CredentialSnapshotError> + Send + Sync>;

/// The installed listener plus the mutation lane (`listener` / `mutationTail`).
#[derive(Default)]
pub struct PortableCredentialSnapshot {
    listener: RwLock<Option<SnapshotListener>>,
    reload: RwLock<Option<SnapshotReload>>,
    mutations: SerialQueue,
}

impl std::fmt::Debug for PortableCredentialSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortableCredentialSnapshot").finish_non_exhaustive()
    }
}

impl PortableCredentialSnapshot {
    /// No listener and an idle lane.
    pub fn new() -> Self {
        Self::default()
    }

    /// `setPortableCredentialSnapshotListener`.
    pub fn set_listener(&self, next: impl Fn() -> Result<(), CredentialSnapshotError> + Send + Sync + 'static) {
        *self.listener.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(next));
    }

    /// What [`Self::reload`] runs (`reloadAndReconcilePortableConfig`).
    pub fn set_reload(&self, next: impl Fn() -> Result<bool, CredentialSnapshotError> + Send + Sync + 'static) {
        *self.reload.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(next));
    }

    /// Reads `config.json` again after an edit made outside Aiden, and settles the keys of what
    /// changed before anybody is told. Whether it changed; `false` while it can't be read safely.
    pub fn reload(&self) -> Result<bool, CredentialSnapshotError> {
        let reload = self.reload.read().unwrap_or_else(PoisonError::into_inner).clone();
        reload.map_or(Ok(false), |reload| reload())
    }

    /// `syncPortableCredentialSnapshot`: run the installed listener to completion.
    pub fn sync(&self) -> Result<(), CredentialSnapshotError> {
        // Clone out of the lock so a listener may replace itself or read it again.
        let listener = self.listener.read().unwrap_or_else(PoisonError::into_inner).clone();
        match listener {
            Some(listener) => listener(),
            None => Ok(()),
        }
    }

    /// `mutatePortableConfigAndSync`: one mutation at a time, in call order, each bracketed by
    /// its own sync. The listener runs outside `mutation`, so it may enter the same credential
    /// queues the mutation uses without self-deadlocking. A failed baseline sync skips the
    /// mutation; a failed mutation skips the reconciliation; either way the next call runs.
    pub fn mutate_and_sync<R, E>(&self, mutation: impl FnOnce() -> Result<R, E>) -> Result<R, E>
    where
        E: From<CredentialSnapshotError>,
    {
        self.mutations.run(|| {
            // Establish the last-safe baseline before the mutation can reload and absorb an
            // unrelated external edit, so the post-mutation sync reconciles that exact transition.
            self.sync()?;
            let value = mutation()?;
            self.sync()?;
            Ok(value)
        })
    }

    /// Calls waiting behind the running mutation (a test seam for ordering checks).
    pub fn queued_mutations(&self) -> u64 {
        self.mutations.waiting()
    }
}
