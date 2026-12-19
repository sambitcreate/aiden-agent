//! Ports the runtime half of main/services/web-search-key-pool-core.ts: the process-local
//! cooldown tracker and the failover runner.
//!
//! The pool is pure: no secret store and no clock unless one is injected. Keys pass through
//! [`run_with_key_pool`] only as opaque values handed to the caller's request function. They are
//! never stored in tracker state, errors, or `Debug` output.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

/// `WEB_SEARCH_KEY_POOL_PROVIDER_IDS`: providers whose adapter rotates through several keys.
pub const WEB_SEARCH_KEY_POOL_PROVIDER_IDS: [&str; 1] = ["tavily"];

/// `webSearchKeyPoolSupported` for a search provider.
pub fn web_search_key_pool_supported(provider_id: &str) -> bool {
    WEB_SEARCH_KEY_POOL_PROVIDER_IDS.contains(&provider_id)
}

/// `WebSearchKeyPoolStrategy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyPoolStrategy {
    /// Always start at the first key.
    #[default]
    Ordered,
    /// Start one position later on every call.
    RoundRobin,
}

/// `WebSearchPooledKey`: one saved key. `Debug` never prints the key.
#[derive(Clone, PartialEq, Eq)]
pub struct PooledKey {
    /// The entry id (`k0`, a UUID, ...).
    pub id: String,
    /// The secret.
    pub key: String,
}

impl std::fmt::Debug for PooledKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PooledKey").field("id", &self.id).finish_non_exhaustive()
    }
}

/// `WebSearchKeyPool`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyPool {
    /// Attempt order.
    pub strategy: KeyPoolStrategy,
    /// The keys, in pool order.
    pub keys: Vec<PooledKey>,
}

/// `WebSearchKeyPoolCooldownReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CooldownReason {
    /// A rejected credential (401/403).
    Auth,
    /// A rate limit or exhausted quota (429).
    Quota,
}

/// `WebSearchKeyPoolCooldownPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CooldownPolicy {
    /// First quota/rate-limit cooldown; doubles per consecutive failure.
    pub quota_base_ms: i64,
    /// Longest quota cooldown.
    pub quota_max_ms: i64,
    /// First rejected-credential cooldown; doubles per consecutive failure.
    pub auth_base_ms: i64,
    /// Longest rejected-credential cooldown.
    pub auth_max_ms: i64,
}

/// `DEFAULT_WEB_SEARCH_KEY_POOL_COOLDOWN_POLICY`.
pub const DEFAULT_COOLDOWN_POLICY: CooldownPolicy = CooldownPolicy {
    quota_base_ms: 60_000,
    quota_max_ms: 60 * 60_000,
    auth_base_ms: 15 * 60_000,
    auth_max_ms: 24 * 60 * 60_000,
};

/// `WebSearchKeyPoolCooldown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cooldown {
    /// Why the key is resting.
    pub reason: CooldownReason,
    /// Wall-clock milliseconds it rests until.
    pub until: i64,
    /// Same-kind failures in a row.
    pub consecutive_failures: u32,
}

/// `MAX_WEB_SEARCH_KEY_POOL_ENTRIES`.
pub const MAX_KEY_POOL_ENTRIES: usize = 8;
/// `MAX_WEB_SEARCH_KEY_POOL_LABEL_CHARS`.
pub const MAX_KEY_POOL_LABEL_CHARS: usize = 48;
/// `WEB_SEARCH_KEY_POOL_PRIMARY_ENTRY_ID`.
pub const PRIMARY_ENTRY_ID: &str = "primary";

/// `WebSearchKeyPoolEntryMetadata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolEntryMetadata {
    /// Opaque entry id.
    pub id: String,
    /// User-visible label.
    pub label: String,
    /// Epoch milliseconds (zero for a key saved before pools existed).
    pub added_at: i64,
}

/// `WebSearchKeyPoolDocument`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPoolDocument {
    /// Always 1.
    pub version: u32,
    /// Attempt order.
    pub strategy: KeyPoolStrategy,
    /// Entries in pool order.
    pub entries: Vec<PoolEntryMetadata>,
}

impl Default for KeyPoolDocument {
    fn default() -> Self {
        Self { version: 1, strategy: KeyPoolStrategy::Ordered, entries: Vec::new() }
    }
}

/// `EMPTY_WEB_SEARCH_KEY_POOL_DOCUMENT`.
pub fn empty_key_pool_document() -> KeyPoolDocument {
    KeyPoolDocument::default()
}

pub fn is_entry_id(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `normalizeWebSearchKeyPoolLabel`: bounded, controls collapsed to spaces.
pub fn normalize_label(value: Option<&str>, fallback: &str) -> String {
    let Some(value) = value else { return fallback.to_owned() };
    let cleaned: String = value
        .chars()
        .map(|c| if (c as u32) <= 0x1f || (0x7f..=0x9f).contains(&(c as u32)) { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() { fallback.to_owned() } else { collapsed.chars().take(MAX_KEY_POOL_LABEL_CHARS).collect() }
}

/// `parseWebSearchKeyPoolDocument`: malformed, duplicated, oversized or future-versioned is
/// rejected as a whole (`None` = "no index").
pub fn parse_key_pool_document(raw: &str) -> Option<KeyPoolDocument> {
    if raw.is_empty() || raw.len() > 64 * 1_024 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let object = value.as_object()?;
    if object.get("version").and_then(serde_json::Value::as_f64) != Some(1.0) {
        return None;
    }
    let strategy = match object.get("strategy").and_then(serde_json::Value::as_str)? {
        "ordered" => KeyPoolStrategy::Ordered,
        "round-robin" => KeyPoolStrategy::RoundRobin,
        _ => return None,
    };
    let entries = object.get("entries")?.as_array()?;
    if entries.len() > MAX_KEY_POOL_ENTRIES {
        return None;
    }
    let mut seen: Vec<String> = Vec::new();
    let mut parsed = Vec::with_capacity(entries.len());
    for (index, candidate) in entries.iter().enumerate() {
        let candidate = candidate.as_object()?;
        let id = candidate.get("id")?.as_str()?;
        if !is_entry_id(id) || seen.iter().any(|s| s == id) {
            return None;
        }
        let added_at = candidate.get("addedAt")?.as_f64()?;
        if added_at.fract() != 0.0 || !(0.0..=9_007_199_254_740_991.0).contains(&added_at) {
            return None;
        }
        seen.push(id.to_owned());
        parsed.push(PoolEntryMetadata {
            id: id.to_owned(),
            label: normalize_label(
                candidate.get("label").and_then(serde_json::Value::as_str),
                &format!("Key {}", index + 1),
            ),
            added_at: added_at as i64,
        });
    }
    Some(KeyPoolDocument { version: 1, strategy, entries: parsed })
}

/// `serializeWebSearchKeyPoolDocument`.
pub fn serialize_key_pool_document(document: &KeyPoolDocument) -> String {
    let entries: Vec<serde_json::Value> = document
        .entries
        .iter()
        .map(|entry| serde_json::json!({ "id": entry.id, "label": entry.label, "addedAt": entry.added_at }))
        .collect();
    serde_json::json!({
        "version": 1,
        "strategy": match document.strategy {
            KeyPoolStrategy::Ordered => "ordered",
            KeyPoolStrategy::RoundRobin => "round-robin",
        },
        "entries": entries,
    })
    .to_string()
}

/// `WebSearchKeyPoolRendererEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererEntry {
    /// Entry id.
    pub id: String,
    /// Label.
    pub label: String,
    /// Added at.
    pub added_at: i64,
    /// Active cooldown, when any.
    pub cooldown: Option<Cooldown>,
}

/// `WebSearchKeyPoolRendererState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererState {
    /// Provider.
    pub provider_id: String,
    /// Strategy.
    pub strategy: KeyPoolStrategy,
    /// Entry cap.
    pub max_entries: usize,
    /// Entries.
    pub entries: Vec<RendererEntry>,
    /// When main produced this projection.
    pub observed_at: i64,
}

/// `webSearchKeyPoolRendererState`: labels and cooldowns only, never key material.
pub fn renderer_state(provider_id: &str, document: &KeyPoolDocument, tracker: &KeyPoolTracker) -> RendererState {
    RendererState {
        provider_id: provider_id.to_owned(),
        strategy: document.strategy,
        max_entries: MAX_KEY_POOL_ENTRIES,
        observed_at: tracker.current_time(),
        entries: document
            .entries
            .iter()
            .map(|entry| RendererEntry {
                id: entry.id.clone(),
                label: entry.label.clone(),
                added_at: entry.added_at,
                cooldown: tracker.cooldown(provider_id, &entry.id),
            })
            .collect(),
    }
}

/// `moveWebSearchKeyPoolEntry`: one step; boundaries keep the order unchanged.
pub fn move_entry(ids: &[String], index: usize, delta: i32) -> Vec<String> {
    let mut moved = ids.to_vec();
    let Some(target) = index.checked_add_signed(delta as isize) else { return moved };
    if index >= ids.len() || target >= ids.len() {
        return moved;
    }
    let value = moved.remove(index);
    moved.insert(target, value);
    moved
}

/// `reorderWebSearchKeyPoolEntries`: the new order must be an exact permutation.
pub fn reorder_entries<T: Clone>(entries: &[T], ids: &[String], id_of: impl Fn(&T) -> String) -> Option<Vec<T>> {
    let mut current: Vec<String> = entries.iter().map(&id_of).collect();
    if ids.len() != current.len() {
        return None;
    }
    let mut ordered = Vec::with_capacity(entries.len());
    for id in ids {
        let position = current.iter().position(|existing| existing == id)?;
        current.remove(position);
        ordered.push(entries.iter().find(|entry| id_of(entry) == *id)?.clone());
    }
    if !current.is_empty() {
        return None;
    }
    Some(ordered)
}

/// `formatWebSearchKeyPoolCooldown`: `45s`, `12m`, `3h 5m`.
pub fn format_cooldown(until: i64, now: i64) -> String {
    let remaining_ms = (until - now).max(0);
    let seconds = (remaining_ms + 999) / 1_000;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = (seconds + 59) / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
}

/// Wall-clock milliseconds (`Date.now`), injected.
pub type NowMs = Arc<dyn Fn() -> i64 + Send + Sync>;

/// `WebSearchKeyPoolTracker`: process-local cooldown and round-robin state. Deliberately not
/// persisted: a restart gives every key a fresh chance and nothing about provider failures is
/// written to disk.
pub struct KeyPoolTracker {
    records: Mutex<HashMap<(String, String), Cooldown>>,
    cursors: Mutex<HashMap<String, usize>>,
    now: NowMs,
    policy: CooldownPolicy,
}

impl std::fmt::Debug for KeyPoolTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyPoolTracker").field("policy", &self.policy).finish_non_exhaustive()
    }
}

impl KeyPoolTracker {
    /// A tracker on `now` with the default policy.
    pub fn new(now: NowMs) -> Self {
        Self::with_policy(now, DEFAULT_COOLDOWN_POLICY)
    }

    /// The process-wide tracker (TS `webSearchKeyPoolTracker`, shared by Web Search and
    /// extraction): every service built for a turn shares it, so a key that hit its quota stays
    /// cooling across searches and turns until its cooldown ends or Aiden restarts. The first
    /// caller's clock is the one it keeps.
    pub fn shared(now: impl FnOnce() -> NowMs) -> Arc<Self> {
        static SHARED: std::sync::OnceLock<Arc<KeyPoolTracker>> = std::sync::OnceLock::new();
        Arc::clone(SHARED.get_or_init(|| Arc::new(Self::new(now()))))
    }

    /// A tracker with an explicit policy.
    pub fn with_policy(now: NowMs, policy: CooldownPolicy) -> Self {
        Self { records: Mutex::default(), cursors: Mutex::default(), now, policy }
    }

    /// `currentTime()`.
    pub fn current_time(&self) -> i64 {
        (self.now)()
    }

    /// `order(providerId, entryIds, strategy)`: the attempt order for one request.
    pub fn order(&self, provider_id: &str, entry_ids: &[String], strategy: KeyPoolStrategy) -> Vec<String> {
        if strategy == KeyPoolStrategy::Ordered || entry_ids.len() < 2 {
            return entry_ids.to_vec();
        }
        let mut cursors = self.cursors.lock().unwrap_or_else(PoisonError::into_inner);
        let cursor = cursors.get(provider_id).copied().unwrap_or(0);
        cursors.insert(provider_id.to_owned(), (cursor + 1) % entry_ids.len());
        let start = cursor % entry_ids.len();
        [&entry_ids[start..], &entry_ids[..start]].concat()
    }

    /// `cooldown(providerId, entryId)`: the active cooldown, or `None` when the key is eligible.
    pub fn cooldown(&self, provider_id: &str, entry_id: &str) -> Option<Cooldown> {
        let records = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        records.get(&(provider_id.to_owned(), entry_id.to_owned())).filter(|r| r.until > self.current_time()).copied()
    }

    /// `recordFailure`: escalates only a repeated failure of the same kind.
    pub fn record_failure(&self, provider_id: &str, entry_id: &str, reason: CooldownReason) -> Cooldown {
        let mut records = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (provider_id.to_owned(), entry_id.to_owned());
        let consecutive_failures = match records.get(&key) {
            Some(previous) if previous.reason == reason => previous.consecutive_failures + 1,
            _ => 1,
        };
        let (base, max) = match reason {
            CooldownReason::Auth => (self.policy.auth_base_ms, self.policy.auth_max_ms),
            CooldownReason::Quota => (self.policy.quota_base_ms, self.policy.quota_max_ms),
        };
        let duration = max.min(base.saturating_mul(1_i64 << (consecutive_failures - 1).min(20)));
        let record = Cooldown { reason, until: self.current_time() + duration, consecutive_failures };
        records.insert(key, record);
        record
    }

    /// `recordSuccess`.
    pub fn record_success(&self, provider_id: &str, entry_id: &str) {
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(provider_id.to_owned(), entry_id.to_owned()));
    }

    /// `clear(providerId, entryId?)`: makes one key (or a provider's whole pool) eligible again.
    pub fn clear(&self, provider_id: &str, entry_id: Option<&str>) {
        let mut records = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        match entry_id {
            Some(entry_id) => {
                records.remove(&(provider_id.to_owned(), entry_id.to_owned()));
            }
            None => {
                records.retain(|(provider, _), _| provider != provider_id);
                self.cursors.lock().unwrap_or_else(PoisonError::into_inner).remove(provider_id);
            }
        }
    }

    /// `retain(providerId, entryIds)`: drops state for entries that no longer exist.
    pub fn retain(&self, provider_id: &str, entry_ids: &[String]) {
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(provider, entry), _| provider != provider_id || entry_ids.contains(entry));
    }
}

/// Why [`run_with_key_pool`] gave up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyPoolError<E> {
    /// A failure another key would not fix (the request's own error).
    Failed(E),
    /// Every key is rejected or cooling down: `Quota` when any key is only rate-limited (a later
    /// request can retry), otherwise `Auth`. No request was sent for a cooling key.
    Exhausted(CooldownReason),
    /// Cancelled between attempts.
    Cancelled,
}

/// `runWithWebSearchKeyPool`: keys are tried in pool order (rotated for round-robin), skipping
/// keys that are cooling down. A failure `classify` maps to a cooldown reason rests that key and
/// moves to the next; any other failure stops at once.
pub fn run_with_key_pool<T, E>(
    provider_id: &str,
    pool: &KeyPool,
    tracker: &KeyPoolTracker,
    cancelled: &dyn Fn() -> bool,
    classify: impl Fn(&E) -> Option<CooldownReason>,
    mut run: impl FnMut(&str) -> Result<T, E>,
) -> Result<T, KeyPoolError<E>> {
    if pool.keys.is_empty() {
        return Err(KeyPoolError::Exhausted(CooldownReason::Auth));
    }
    let ids: Vec<String> = pool.keys.iter().map(|entry| entry.id.clone()).collect();
    let mut saw_quota = false;
    for entry_id in tracker.order(provider_id, &ids, pool.strategy) {
        let Some(entry) = pool.keys.iter().find(|entry| entry.id == entry_id) else { continue };
        if let Some(cooling) = tracker.cooldown(provider_id, &entry_id) {
            saw_quota |= cooling.reason == CooldownReason::Quota;
            continue;
        }
        if cancelled() {
            return Err(KeyPoolError::Cancelled);
        }
        match run(&entry.key) {
            Ok(result) => {
                tracker.record_success(provider_id, &entry_id);
                return Ok(result);
            }
            Err(error) => {
                let Some(reason) = classify(&error) else { return Err(KeyPoolError::Failed(error)) };
                tracker.record_failure(provider_id, &entry_id, reason);
                saw_quota |= reason == CooldownReason::Quota;
                if cancelled() {
                    return Err(KeyPoolError::Cancelled);
                }
            }
        }
    }
    Err(KeyPoolError::Exhausted(if saw_quota { CooldownReason::Quota } else { CooldownReason::Auth }))
}
