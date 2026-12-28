//! Process-owned runtime inventory lease registry:
//! `main/services/bot-runtime-inventory-lease.ts`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::capability::abort::BotAbortSignal;

/// Error raised when a runtime inventory lease is no longer current.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Bot runtime capabilities changed.")]
pub struct BotRuntimeInventoryLeaseInvalidError;

/// Mutation categories that invalidate runtime inventory leases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotRuntimeInventoryMutation {
    /// Settings changed.
    Settings,
    /// Provider configuration changed.
    ProviderConfiguration,
    /// Provider credential changed.
    ProviderCredential,
    /// MCP configuration changed.
    McpConfiguration,
    /// MCP credential changed.
    McpCredential,
    /// Configured skills changed.
    SkillConfiguration,
    /// Discovered skill content changed.
    SkillContent,
    /// Observed inventory fingerprint drifted.
    InventoryChanged,
}

struct ActiveLease {
    id: u64,
    generation: u64,
    signal: BotAbortSignal,
}

struct RegistryState {
    generation: u64,
    configured: u64,
    next_id: u64,
    active: Vec<Arc<ActiveLease>>,
    fingerprints: HashMap<String, String>,
}

/// Process-owned fence for authority facts outside the durable Bot policy store.
#[derive(Clone)]
pub struct BotRuntimeInventoryLeaseRegistry {
    state: Arc<Mutex<RegistryState>>,
}

impl Default for BotRuntimeInventoryLeaseRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BotRuntimeInventoryLeaseRegistry {
    /// Create a new registry starting at generation 1.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(RegistryState {
                generation: 1,
                configured: 0,
                next_id: 1,
                active: Vec::new(),
                fingerprints: HashMap::new(),
            })),
        }
    }

    /// Acquire a new lease pinned to the current generation.
    pub fn acquire(&self) -> BotRuntimeInventoryLease {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = st.next_id;
        st.next_id += 1;
        let active = Arc::new(ActiveLease { id, generation: st.generation, signal: BotAbortSignal::new() });
        st.active.push(active.clone());
        BotRuntimeInventoryLease { registry: self.state.clone(), active, released: Arc::new(AtomicBool::new(false)) }
    }

    /// Advance the generation, clear fingerprints, and abort all active leases.
    pub fn invalidate(&self, reason: BotRuntimeInventoryMutation) {
        let to_abort = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.generation = st.generation.saturating_add(1);
            if reason != BotRuntimeInventoryMutation::InventoryChanged {
                st.configured = st.configured.saturating_add(1);
            }
            st.fingerprints.clear();
            std::mem::take(&mut st.active)
        };
        for lease in to_abort {
            lease.signal.abort("Bot runtime capabilities changed.");
        }
    }

    /// Publish a snapshot fingerprint; first observation sets baseline, drift invalidates.
    pub fn publish_fingerprint(&self, scope: &str, fingerprint: &str) {
        let changed = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev = st.fingerprints.insert(scope.to_owned(), fingerprint.to_owned());
            prev.is_some_and(|p| p != fingerprint)
        };
        if changed {
            self.invalidate(BotRuntimeInventoryMutation::InventoryChanged);
        }
    }

    /// Number of currently held leases.
    pub fn active_count(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).active.len()
    }

    /// How often a provider, key, connector, setting or skill changed. Drift that was only observed (more
    /// folders, for one) doesn't count.
    pub fn configuration_revision(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).configured
    }

    /// Current monotonic revision number.
    pub fn revision(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).generation
    }
}

/// A held runtime inventory lease.
#[derive(Clone)]
pub struct BotRuntimeInventoryLease {
    registry: Arc<Mutex<RegistryState>>,
    active: Arc<ActiveLease>,
    released: Arc<AtomicBool>,
}

impl BotRuntimeInventoryLease {
    /// The generation this lease was acquired at.
    pub fn generation(&self) -> u64 {
        self.active.generation
    }

    /// Abort signal fired when this lease is invalidated.
    pub fn signal(&self) -> &BotAbortSignal {
        &self.active.signal
    }

    /// Assert that this lease is still held and current.
    pub fn assert_current(&self) -> Result<(), BotRuntimeInventoryLeaseInvalidError> {
        if self.released.load(Ordering::SeqCst)
            || self.active.signal.aborted()
            || self.active.generation != self.registry.lock().unwrap_or_else(|e| e.into_inner()).generation
        {
            return Err(BotRuntimeInventoryLeaseInvalidError);
        }
        Ok(())
    }

    /// Idempotently release this lease.
    pub fn release(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut st = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        st.active.retain(|a| a.id != self.active.id);
    }
}

/// Process-wide singleton registry (`botRuntimeInventoryLeases`).
pub fn bot_runtime_inventory_leases() -> &'static BotRuntimeInventoryLeaseRegistry {
    static REG: OnceLock<BotRuntimeInventoryLeaseRegistry> = OnceLock::new();
    REG.get_or_init(BotRuntimeInventoryLeaseRegistry::new)
}

/// Invalidate the process-wide inventory lease registry.
pub fn invalidate_bot_runtime_inventory_authority(reason: BotRuntimeInventoryMutation) {
    bot_runtime_inventory_leases().invalidate(reason);
}

/// Error from `read_under_fresh_bot_runtime_inventory_lease`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreshLeaseReadError<E> {
    /// Lease was fenced on all attempts.
    Invalidated(BotRuntimeInventoryLeaseInvalidError),
    /// Non-fence read error.
    Read(E),
}

/// Run `read` under a fresh lease, retrying up to `attempts` times on mid-read fences.
pub fn read_under_fresh_bot_runtime_inventory_lease<T, E, F>(
    registry: &BotRuntimeInventoryLeaseRegistry,
    mut read: F,
    attempts: usize,
) -> Result<(BotRuntimeInventoryLease, T), FreshLeaseReadError<E>>
where
    F: FnMut(&BotRuntimeInventoryLease) -> Result<T, FreshLeaseReadError<E>>,
{
    let max_attempts = attempts.max(1);
    for attempt in 1..=max_attempts {
        let lease = registry.acquire();
        match read(&lease) {
            Ok(val) => match lease.assert_current() {
                Ok(()) => return Ok((lease, val)),
                Err(err) => {
                    lease.release();
                    if attempt >= max_attempts {
                        return Err(FreshLeaseReadError::Invalidated(err));
                    }
                }
            },
            Err(FreshLeaseReadError::Invalidated(err)) => {
                lease.release();
                if attempt >= max_attempts {
                    return Err(FreshLeaseReadError::Invalidated(err));
                }
            }
            Err(FreshLeaseReadError::Read(err)) => {
                let aborted = lease.signal().aborted();
                lease.release();
                if !aborted || attempt >= max_attempts {
                    return Err(FreshLeaseReadError::Read(err));
                }
            }
        }
    }
    Err(FreshLeaseReadError::Invalidated(BotRuntimeInventoryLeaseInvalidError))
}
