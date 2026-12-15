//! Process-owned Bot capability leases: `main/services/bot-capability-lease.ts`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::types::{assert_bot_identity, capability_limits, is_path_safe_bot_capability_id};

type AbortListener = Box<dyn FnOnce() + Send>;
type ListenerList = Arc<Mutex<Vec<AbortListener>>>;

const INVALIDATED: &str = "Bot access changed while this work was active.";
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
static NEXT_LEASE_ID: AtomicU64 = AtomicU64::new(1);

/// `BotCapabilityLeaseIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityLeaseIdentity {
    /// The device/audience that holds the lease.
    pub audience_id: String,
    /// The Bot id.
    pub bot_id: String,
    /// Durable Bot policy epoch.
    pub bot_policy_epoch: i64,
    /// Optional chat id.
    pub chat_id: Option<String>,
    /// Optional chat policy epoch (must pair with `chat_id`).
    pub chat_policy_epoch: Option<i64>,
}

/// A cloneable abort signal with synchronous listeners.
#[derive(Clone, Default)]
pub struct BotLeaseSignal {
    aborted: Arc<AtomicBool>,
    listeners: ListenerList,
}

impl BotLeaseSignal {
    /// Whether the signal is aborted.
    pub fn aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }

    /// Register a listener called synchronously when aborted (never when already aborted).
    pub fn add_abort_listener(&self, listener: impl FnOnce() + Send + 'static) {
        if self.aborted() {
            return;
        }
        let mut listeners = self.listeners.lock().unwrap_or_else(|p| p.into_inner());
        if self.aborted() {
            return;
        }
        listeners.push(Box::new(listener));
    }

    fn abort(&self) {
        if self.aborted.swap(true, Ordering::SeqCst) {
            return;
        }
        let listeners: Vec<_> = {
            let mut guard = self.listeners.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *guard)
        };
        for listener in listeners {
            listener();
        }
    }
}

/// A Bot capability lease failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotCapabilityLeaseError {
    /// Invalid identity or audience.
    #[error("{0}")]
    Invalid(String),
    /// Stale or rolled-back epoch.
    #[error("{0}")]
    Stale(String),
    /// The lease was invalidated or released.
    #[error("{0}")]
    Invalidated(String),
}

struct ActiveLease {
    id: u64,
    audience_id: String,
    chat_id: Option<String>,
    signal: BotLeaseSignal,
}

struct ChatEntry {
    generation: i64,
    policy_epoch: i64,
}

struct BotLeaseEntry {
    generation: i64,
    policy_epoch: i64,
    active: Vec<ActiveLease>,
    chats: HashMap<String, ChatEntry>,
}

impl BotLeaseEntry {
    fn new(policy_epoch: i64) -> Self {
        Self { generation: 1, policy_epoch, active: Vec::new(), chats: HashMap::new() }
    }
}

struct LeaseShared {
    entries: Arc<Mutex<HashMap<String, BotLeaseEntry>>>,
    released: AtomicBool,
}

/// An active Bot authority lease.
#[derive(Clone)]
pub struct BotCapabilityAuthorityLease {
    audience_id: String,
    bot_id: String,
    bot_policy_epoch: i64,
    chat_id: Option<String>,
    chat_policy_epoch: Option<i64>,
    signal: BotLeaseSignal,
    lease_id: u64,
    bot_generation: i64,
    active_chat_generation: Option<i64>,
    shared: Arc<LeaseShared>,
}

impl std::fmt::Debug for BotCapabilityAuthorityLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotCapabilityAuthorityLease")
            .field("audience_id", &self.audience_id)
            .field("bot_id", &self.bot_id)
            .field("bot_policy_epoch", &self.bot_policy_epoch)
            .finish()
    }
}

impl BotCapabilityAuthorityLease {
    /// The lease audience.
    pub fn audience_id(&self) -> &str {
        &self.audience_id
    }
    /// The Bot id.
    pub fn bot_id(&self) -> &str {
        &self.bot_id
    }
    /// The durable Bot policy epoch.
    pub fn bot_policy_epoch(&self) -> i64 {
        self.bot_policy_epoch
    }
    /// The chat id, if any.
    pub fn chat_id(&self) -> Option<&str> {
        self.chat_id.as_deref()
    }
    /// The chat policy epoch, if any.
    pub fn chat_policy_epoch(&self) -> Option<i64> {
        self.chat_policy_epoch
    }
    /// The abort signal.
    pub fn signal(&self) -> BotLeaseSignal {
        self.signal.clone()
    }

    /// Synchronous fence immediately before each tool effect.
    pub fn assert_current(&self) -> Result<(), BotCapabilityLeaseError> {
        if self.shared.released.load(Ordering::SeqCst) || self.signal.aborted() {
            return Err(BotCapabilityLeaseError::Invalidated(INVALIDATED.to_owned()));
        }
        let entries = self.shared.entries.lock().unwrap_or_else(|p| p.into_inner());
        let Some(current) = entries.get(&self.bot_id) else {
            return Err(BotCapabilityLeaseError::Invalidated(INVALIDATED.to_owned()));
        };
        if current.generation != self.bot_generation || current.policy_epoch != self.bot_policy_epoch {
            return Err(BotCapabilityLeaseError::Invalidated(INVALIDATED.to_owned()));
        }
        if !current.active.iter().any(|lease| lease.id == self.lease_id) {
            return Err(BotCapabilityLeaseError::Invalidated(INVALIDATED.to_owned()));
        }
        if let Some(chat_id) = &self.chat_id {
            let Some(chat) = current.chats.get(chat_id) else {
                return Err(BotCapabilityLeaseError::Invalidated(INVALIDATED.to_owned()));
            };
            if Some(chat.generation) != self.active_chat_generation || Some(chat.policy_epoch) != self.chat_policy_epoch
            {
                return Err(BotCapabilityLeaseError::Invalidated(INVALIDATED.to_owned()));
            }
        }
        Ok(())
    }

    /// Release the lease; idempotent.
    pub fn release(&self) {
        if self.shared.released.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut entries = self.shared.entries.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = entries.get_mut(&self.bot_id) {
            entry.active.retain(|lease| lease.id != self.lease_id);
        }
    }
}

/// Process-owned authority fence (`BotCapabilityLeaseRegistry`).
#[derive(Clone, Default)]
pub struct BotCapabilityLeaseRegistry {
    entries: Arc<Mutex<HashMap<String, BotLeaseEntry>>>,
}

impl BotCapabilityLeaseRegistry {
    /// A new registry.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, BotLeaseEntry>> {
        self.entries.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn ensure_entry<'a>(
        entries: &'a mut HashMap<String, BotLeaseEntry>,
        bot_id: &str,
        initial_policy_epoch: i64,
    ) -> Result<&'a mut BotLeaseEntry, BotCapabilityLeaseError> {
        let safe_bot_id = assert_bot_identity(bot_id, "bot").map_err(BotCapabilityLeaseError::Invalid)?;
        let entry = entries.entry(safe_bot_id).or_insert_with(|| BotLeaseEntry::new(initial_policy_epoch));
        Ok(entry)
    }

    fn next_generation(value: i64) -> Result<i64, BotCapabilityLeaseError> {
        if value >= MAX_SAFE_INTEGER {
            return Err(BotCapabilityLeaseError::Invalid("Bot capability lease generation is exhausted.".to_owned()));
        }
        Ok(value + 1)
    }

    /// Remove and abort matching leases, repeating so leases acquired from an abort listener
    /// are fenced too. Signals are aborted with no registry lock held so listeners may re-enter.
    fn drain_bot_matching(&self, bot_id: &str, predicate: impl Fn(&ActiveLease) -> bool + Copy) {
        loop {
            let signals = {
                let mut entries = self.lock();
                let Some(entry) = entries.get_mut(bot_id) else { break };
                let mut signals = Vec::new();
                let mut index = 0;
                while index < entry.active.len() {
                    if predicate(&entry.active[index]) {
                        signals.push(entry.active.remove(index).signal);
                    } else {
                        index += 1;
                    }
                }
                signals
            };
            if signals.is_empty() {
                break;
            }
            for signal in signals {
                signal.abort();
            }
        }
    }

    /// Acquire a lease.
    pub fn acquire(
        &self,
        identity: &BotCapabilityLeaseIdentity,
    ) -> Result<BotCapabilityAuthorityLease, BotCapabilityLeaseError> {
        if !is_path_safe_bot_capability_id(&identity.audience_id, capability_limits::CHAT_ID_CHARS) {
            return Err(BotCapabilityLeaseError::Invalid("Invalid Bot capability lease audience.".to_owned()));
        }
        let bot_id = assert_bot_identity(&identity.bot_id, "bot").map_err(BotCapabilityLeaseError::Invalid)?;
        let bot_policy_epoch = assert_epoch(identity.bot_policy_epoch, "policy")?;
        if identity.chat_id.is_some() != identity.chat_policy_epoch.is_some() {
            return Err(BotCapabilityLeaseError::Invalid(
                "Bot chat lease identity and epoch must be supplied together.".to_owned(),
            ));
        }
        let chat_id = match &identity.chat_id {
            None => None,
            Some(chat_id) => Some(assert_bot_identity(chat_id, "chat").map_err(BotCapabilityLeaseError::Invalid)?),
        };
        let chat_policy_epoch = match identity.chat_policy_epoch {
            None => None,
            Some(epoch) => Some(assert_epoch(epoch, "chat policy")?),
        };
        let mut aborted_signals = Vec::new();
        {
            let mut entries = self.lock();
            let bot_entry = Self::ensure_entry(&mut entries, &bot_id, bot_policy_epoch)?;
            if bot_policy_epoch < bot_entry.policy_epoch {
                return Err(BotCapabilityLeaseError::Stale("Bot capability policy lease is stale.".to_owned()));
            }
            if bot_policy_epoch > bot_entry.policy_epoch {
                bot_entry.policy_epoch = bot_policy_epoch;
                bot_entry.generation = Self::next_generation(bot_entry.generation)?;
                aborted_signals.extend(std::mem::take(&mut bot_entry.active).into_iter().map(|lease| lease.signal));
            }
            if let (Some(chat_id), Some(chat_policy_epoch)) = (&chat_id, chat_policy_epoch) {
                let entry = Self::ensure_entry(&mut entries, &bot_id, bot_policy_epoch)?;
                let bump = match entry.chats.get(chat_id) {
                    None => false,
                    Some(chat) if chat_policy_epoch < chat.policy_epoch => {
                        return Err(BotCapabilityLeaseError::Stale(
                            "Bot chat capability policy lease is stale.".to_owned(),
                        ));
                    }
                    Some(chat) => chat_policy_epoch > chat.policy_epoch,
                };
                if bump {
                    if let Some(chat) = entry.chats.get_mut(chat_id) {
                        chat.policy_epoch = chat_policy_epoch;
                        chat.generation = Self::next_generation(chat.generation)?;
                    }
                    let mut index = 0;
                    while index < entry.active.len() {
                        if entry.active[index].chat_id.as_deref() == Some(chat_id.as_str()) {
                            aborted_signals.push(entry.active.remove(index).signal);
                        } else {
                            index += 1;
                        }
                    }
                }
                entry
                    .chats
                    .entry(chat_id.clone())
                    .or_insert(ChatEntry { generation: 1, policy_epoch: chat_policy_epoch });
            }
        }
        for signal in aborted_signals {
            signal.abort();
        }
        let mut entries = self.lock();
        let chat_generation = if let (Some(chat_id), Some(_)) = (&chat_id, chat_policy_epoch) {
            let entry = Self::ensure_entry(&mut entries, &bot_id, bot_policy_epoch)?;
            Some(entry.chats.get(chat_id).map(|chat| chat.generation).unwrap_or(1))
        } else {
            None
        };
        let entry = Self::ensure_entry(&mut entries, &bot_id, bot_policy_epoch)?;
        let lease_id = NEXT_LEASE_ID.fetch_add(1, Ordering::SeqCst);
        let signal = BotLeaseSignal::default();
        let bot_generation = entry.generation;
        entry.active.push(ActiveLease {
            id: lease_id,
            audience_id: identity.audience_id.clone(),
            chat_id: chat_id.clone(),
            signal: signal.clone(),
        });
        let shared = Arc::new(LeaseShared { entries: self.entries.clone(), released: AtomicBool::new(false) });
        Ok(BotCapabilityAuthorityLease {
            audience_id: identity.audience_id.clone(),
            bot_id,
            bot_policy_epoch,
            chat_id,
            chat_policy_epoch,
            signal,
            lease_id,
            bot_generation,
            active_chat_generation: chat_generation,
            shared,
        })
    }

    /// Close every active lease for a Bot, including one acquired from an abort listener.
    pub fn invalidate_bot(&self, bot_id: &str) -> Result<(), BotCapabilityLeaseError> {
        let safe_bot_id = assert_bot_identity(bot_id, "bot").map_err(BotCapabilityLeaseError::Invalid)?;
        {
            let mut entries = self.lock();
            let entry = Self::ensure_entry(&mut entries, &safe_bot_id, 1)?;
            entry.generation = Self::next_generation(entry.generation)?;
        }
        self.drain_bot_matching(&safe_bot_id, |_| true);
        Ok(())
    }

    /// Close every active lease for one chat.
    pub fn invalidate_chat(&self, bot_id: &str, chat_id: &str) -> Result<(), BotCapabilityLeaseError> {
        let safe_bot_id = assert_bot_identity(bot_id, "bot").map_err(BotCapabilityLeaseError::Invalid)?;
        let safe_chat_id = assert_bot_identity(chat_id, "chat").map_err(BotCapabilityLeaseError::Invalid)?;
        {
            let mut entries = self.lock();
            let entry = Self::ensure_entry(&mut entries, &safe_bot_id, 1)?;
            let chat = entry.chats.entry(safe_chat_id.clone()).or_insert(ChatEntry { generation: 1, policy_epoch: 1 });
            chat.generation = Self::next_generation(chat.generation)?;
        }
        self.drain_bot_matching(&safe_bot_id, |lease| lease.chat_id.as_deref() == Some(safe_chat_id.as_str()));
        Ok(())
    }

    /// Close every active lease held by one audience.
    pub fn invalidate_audience(&self, audience_id: &str) -> Result<(), BotCapabilityLeaseError> {
        if !is_path_safe_bot_capability_id(audience_id, capability_limits::CHAT_ID_CHARS) {
            return Err(BotCapabilityLeaseError::Invalid("Invalid Bot capability lease audience.".to_owned()));
        }
        loop {
            let signals = {
                let mut entries = self.lock();
                let mut signals = Vec::new();
                for entry in entries.values_mut() {
                    let mut index = 0;
                    while index < entry.active.len() {
                        if entry.active[index].audience_id == audience_id {
                            signals.push(entry.active.remove(index).signal);
                        } else {
                            index += 1;
                        }
                    }
                }
                signals
            };
            if signals.is_empty() {
                break;
            }
            for signal in signals {
                signal.abort();
            }
        }
        Ok(())
    }

    /// Publish a newer Bot policy epoch.
    pub fn publish_bot_epoch(&self, bot_id: &str, policy_epoch: i64) -> Result<(), BotCapabilityLeaseError> {
        let safe_bot_id = assert_bot_identity(bot_id, "bot").map_err(BotCapabilityLeaseError::Invalid)?;
        let changed = {
            let mut entries = self.lock();
            self.publish_bot_epoch_locked(&mut entries, &safe_bot_id, policy_epoch)?
        };
        if changed {
            self.drain_bot_matching(&safe_bot_id, |_| true);
        }
        Ok(())
    }

    fn publish_bot_epoch_locked(
        &self,
        entries: &mut HashMap<String, BotLeaseEntry>,
        bot_id: &str,
        policy_epoch: i64,
    ) -> Result<bool, BotCapabilityLeaseError> {
        let next_epoch = assert_epoch(policy_epoch, "policy")?;
        let safe_bot_id = assert_bot_identity(bot_id, "bot").map_err(BotCapabilityLeaseError::Invalid)?;
        let entry = Self::ensure_entry(entries, &safe_bot_id, next_epoch)?;
        if next_epoch < entry.policy_epoch {
            return Err(BotCapabilityLeaseError::Stale("Bot capability policy epoch rolled back.".to_owned()));
        }
        if next_epoch == entry.policy_epoch {
            return Ok(false);
        }
        entry.policy_epoch = next_epoch;
        entry.generation = Self::next_generation(entry.generation)?;
        Ok(true)
    }

    /// Publish a newer chat policy epoch.
    pub fn publish_chat_epoch(
        &self,
        bot_id: &str,
        chat_id: &str,
        policy_epoch: i64,
    ) -> Result<(), BotCapabilityLeaseError> {
        let safe_bot_id = assert_bot_identity(bot_id, "bot").map_err(BotCapabilityLeaseError::Invalid)?;
        let safe_chat_id = assert_bot_identity(chat_id, "chat").map_err(BotCapabilityLeaseError::Invalid)?;
        let changed = {
            let mut entries = self.lock();
            Self::publish_chat_epoch_locked(&mut entries, &safe_bot_id, &safe_chat_id, policy_epoch)?
        };
        if changed {
            self.drain_bot_matching(&safe_bot_id, |lease| lease.chat_id.as_deref() == Some(safe_chat_id.as_str()));
        }
        Ok(())
    }

    fn publish_chat_epoch_locked(
        entries: &mut HashMap<String, BotLeaseEntry>,
        bot_id: &str,
        chat_id: &str,
        policy_epoch: i64,
    ) -> Result<bool, BotCapabilityLeaseError> {
        let safe_chat_id = assert_bot_identity(chat_id, "chat").map_err(BotCapabilityLeaseError::Invalid)?;
        let next_epoch = assert_epoch(policy_epoch, "chat policy")?;
        let entry = Self::ensure_entry(entries, bot_id, 1)?;
        let chat = entry.chats.entry(safe_chat_id).or_insert(ChatEntry { generation: 1, policy_epoch: next_epoch });
        if next_epoch < chat.policy_epoch {
            return Err(BotCapabilityLeaseError::Stale("Bot chat capability policy epoch rolled back.".to_owned()));
        }
        if next_epoch == chat.policy_epoch {
            return Ok(false);
        }
        chat.policy_epoch = next_epoch;
        chat.generation = Self::next_generation(chat.generation)?;
        Ok(true)
    }

    /// Number of active leases for a Bot.
    pub fn active_count(&self, bot_id: &str) -> Result<usize, BotCapabilityLeaseError> {
        let safe_bot_id = assert_bot_identity(bot_id, "bot").map_err(BotCapabilityLeaseError::Invalid)?;
        let entries = self.lock();
        Ok(entries.get(&safe_bot_id).map_or(0, |entry| entry.active.len()))
    }
}

fn assert_epoch(value: i64, label: &str) -> Result<i64, BotCapabilityLeaseError> {
    if !(1..=MAX_SAFE_INTEGER).contains(&value) {
        return Err(BotCapabilityLeaseError::Invalid(format!("Invalid Bot {label} epoch.")));
    }
    Ok(value)
}

/// The process-wide lease registry (`botCapabilityLeases`).
pub fn bot_capability_leases() -> &'static BotCapabilityLeaseRegistry {
    static REGISTRY: std::sync::OnceLock<BotCapabilityLeaseRegistry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(BotCapabilityLeaseRegistry::new)
}
