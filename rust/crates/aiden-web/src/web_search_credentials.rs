//! Web Search credential access (`createWebSearchCredentialAccess` in
//! `main/services/web-search-credential-core.ts`): main-only reads and writes of one provider's
//! API key, or of a pool-capable provider's key pool, through a narrow encrypted-store seam.
//!
//! - Every read is bound to the credential's endpoint binding, so a key saved for one endpoint is
//!   never used for another.
//! - The pre-v2 Exa key (`exa`) is read only when the namespaced slot is empty, and an explicit
//!   provider removal clears it too, so a removed key cannot reappear through the compatibility
//!   path.
//! - Pool index writes are read-modify-write; they are serialized per access so two quick
//!   Settings actions cannot drop each other's change (`createSerialQueue`).
//! - Write-only key input is validated without ever echoing it in an error.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Value;

use crate::extract_keys::{
    WEB_EXTRACT_CREDENTIAL_PREFIX, WEB_EXTRACT_POOL_ID, WEB_SEARCH_API_KEY_SLOT, web_search_binding,
    web_search_entry_secret_id, web_search_index_secret_id, web_search_secret_id,
};
use crate::search::key_pool::{
    KeyPool, KeyPoolDocument, KeyPoolStrategy, MAX_KEY_POOL_ENTRIES, PRIMARY_ENTRY_ID, PoolEntryMetadata, PooledKey,
    normalize_label, parse_key_pool_document, reorder_entries, serialize_key_pool_document,
    web_search_key_pool_supported,
};
use crate::search::registry::{CredentialKind, ProviderConfig, ReleaseState, web_search_provider_definition};

/// `LEGACY_EXA_SECRET_ID`: the pre-v2 Exa key, kept as a read/migration input.
pub const LEGACY_EXA_SECRET_ID: &str = "exa";
/// `MAX_WEB_SEARCH_CREDENTIAL_CHARS` (code points).
pub const MAX_WEB_SEARCH_CREDENTIAL_CHARS: usize = 16_384;
/// `MAX_WEB_SEARCH_CREDENTIAL_BYTES` (UTF-8).
pub const MAX_WEB_SEARCH_CREDENTIAL_BYTES: usize = 64 * 1_024;

/// A mutation guard: `false` once the Settings action that started a write is no longer current.
pub type IsCurrent<'a> = &'a dyn Fn() -> bool;

/// `WebSearchEncryptedSecretPort`: the encrypted key store seam. Implementations never expose
/// key metadata to the renderer.
pub trait WebSearchSecretPort: Send + Sync {
    /// `getProviderKey(id, binding)`: the key only when its stored binding matches.
    fn get_provider_key(&self, secret_id: &str, binding: &str) -> Option<String>;
    /// `getOrBindLegacyProviderKey`: an unbound legacy key, bound on first read.
    fn get_or_bind_legacy_provider_key(&self, secret_id: &str, binding: &str) -> Option<String>;
    /// `setProviderKey(id, key, binding, isCurrent)`.
    fn set_provider_key(
        &self,
        secret_id: &str,
        key: &str,
        binding: &str,
        is_current: IsCurrent<'_>,
    ) -> Result<(), String>;
    /// `deleteKey(id, isCurrent)`.
    fn delete_key(&self, secret_id: &str, is_current: IsCurrent<'_>) -> Result<(), String>;
    /// `deleteKeyFamily(id, isCurrent)`: the id and every colon-delimited child.
    fn delete_key_family(&self, secret_id: &str, is_current: IsCurrent<'_>) -> Result<(), String>;
}

/// `WebSearchCredentialReference`: a stable, non-secret id and endpoint binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialReference {
    /// A search provider, or the pooled extraction-model credential.
    pub provider_id: String,
    /// Always `api-key`.
    pub credential_slot: &'static str,
    /// `web-search:<provider>:api-key` or `web-extract:<pool>:api-key`.
    pub secret_id: String,
    /// The exact `JSON.stringify` binding TS stores beside the key.
    pub binding: String,
    /// `exa` for Exa only.
    pub legacy_secret_id: Option<&'static str>,
}

fn supports_api_key(provider_id: &str) -> bool {
    web_search_provider_definition(provider_id).is_some_and(|definition| {
        definition.release_state != ReleaseState::Blocked
            && matches!(
                definition.credential_kind,
                CredentialKind::OptionalApiKey
                    | CredentialKind::ApiKey
                    | CredentialKind::EndpointAndApiKey
                    | CredentialKind::ApiKeyAndZone
            )
    })
}

/// `webSearchCredentialReference`.
pub fn web_search_credential_reference(
    provider_id: &str,
    config: Option<&ProviderConfig>,
) -> Result<CredentialReference, String> {
    if provider_id == WEB_EXTRACT_POOL_ID {
        // Bound to the fixed API origin only; the account id is ordinary configuration.
        return Ok(CredentialReference {
            provider_id: provider_id.to_owned(),
            credential_slot: WEB_SEARCH_API_KEY_SLOT,
            secret_id: format!("{WEB_EXTRACT_CREDENTIAL_PREFIX}{provider_id}:{WEB_SEARCH_API_KEY_SLOT}"),
            binding: crate::extract_keys::web_extract_binding(provider_id),
            legacy_secret_id: None,
        });
    }
    if !supports_api_key(provider_id) {
        return Err("This Web Search provider does not accept an API key.".to_owned());
    }
    Ok(CredentialReference {
        provider_id: provider_id.to_owned(),
        credential_slot: WEB_SEARCH_API_KEY_SLOT,
        secret_id: web_search_secret_id(provider_id),
        binding: web_search_binding(provider_id, config)?,
        legacy_secret_id: (provider_id == "exa").then_some(LEGACY_EXA_SECRET_ID),
    })
}

/// `webSearchKeyPoolSupported` (`isWebKeyPoolId`): a pooled search provider or the extraction pool.
fn pool_supported(provider_id: &str) -> bool {
    web_search_key_pool_supported(provider_id) || provider_id == WEB_EXTRACT_POOL_ID
}

fn has_control_character(value: &str) -> bool {
    value.chars().any(|c| (c as u32) <= 0x1f || (0x7f..=0x9f).contains(&(c as u32)))
}

/// `normalizeWebSearchCredential`: validates write-only input without returning or logging it.
pub fn normalize_web_search_credential(value: &Value) -> Result<String, String> {
    let Some(raw) = value.as_str() else { return Err("Web Search credential must be a string.".to_owned()) };
    let normalized = crate::js_trim(raw);
    if normalized.is_empty()
        || has_control_character(normalized)
        || normalized.chars().count() > MAX_WEB_SEARCH_CREDENTIAL_CHARS
        || normalized.len() > MAX_WEB_SEARCH_CREDENTIAL_BYTES
    {
        return Err("Web Search credential is invalid or exceeds its size limit.".to_owned());
    }
    Ok(normalized.to_owned())
}

/// `isWebSearchKeyPoolEntryId`.
fn is_entry_id(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

static ENTRY_ID_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `defaultEntryId`: 16 opaque hex characters.
fn default_entry_id() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut text = String::with_capacity(16);
    for round in 0..2u64 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        // Each `RandomState` is freshly seeded; the counter keeps two ids in one process apart.
        hasher.write_u64(round);
        hasher.write_u64(ENTRY_ID_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        text.push_str(&format!("{:08x}", hasher.finish() as u32));
    }
    text
}

/// Opaque entry ids, injectable for deterministic tests.
pub type EntryIdSource = Arc<dyn Fn() -> String + Send + Sync>;
/// Epoch milliseconds.
pub type NowMs = Arc<dyn Fn() -> i64 + Send + Sync>;

/// `createWebSearchCredentialAccess`.
pub struct WebSearchCredentialAccess {
    secrets: Arc<dyn WebSearchSecretPort>,
    create_entry_id: EntryIdSource,
    now: NowMs,
    /// `poolQueue`: one pool mutation at a time; pool reads wait for it to go idle.
    pool_queue: Mutex<()>,
}

impl std::fmt::Debug for WebSearchCredentialAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSearchCredentialAccess").finish_non_exhaustive()
    }
}

fn always_current() -> bool {
    true
}

impl WebSearchCredentialAccess {
    /// Access over an encrypted store, with random entry ids and the app's clock (`addedAt`).
    pub fn new(secrets: Arc<dyn WebSearchSecretPort>, now: NowMs) -> Self {
        Self { secrets, create_entry_id: Arc::new(default_entry_id), now, pool_queue: Mutex::new(()) }
    }

    /// Deterministic entry ids (tests).
    pub fn with_entry_ids(mut self, ids: EntryIdSource) -> Self {
        self.create_entry_id = ids;
        self
    }

    /// `reference`.
    pub fn reference(&self, provider_id: &str, config: Option<&ProviderConfig>) -> Result<CredentialReference, String> {
        web_search_credential_reference(provider_id, config)
    }

    fn queue(&self) -> std::sync::MutexGuard<'_, ()> {
        self.pool_queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read_primary(&self, reference: &CredentialReference) -> Option<String> {
        if let Some(current) = self.secrets.get_provider_key(&reference.secret_id, &reference.binding) {
            return Some(current);
        }
        reference
            .legacy_secret_id
            .and_then(|legacy| self.secrets.get_or_bind_legacy_provider_key(legacy, &reference.binding))
    }

    fn read_entry_key(&self, reference: &CredentialReference, entry_id: &str) -> Option<String> {
        if entry_id == PRIMARY_ENTRY_ID {
            return self.read_primary(reference);
        }
        let secret_id = web_search_entry_secret_id(&reference.secret_id, entry_id)?;
        self.secrets.get_provider_key(&secret_id, &reference.binding)
    }

    fn index_id(reference: &CredentialReference) -> String {
        web_search_index_secret_id(&reference.secret_id)
    }

    /// `loadPool`: the index resolved against the keys that exist. A key saved before pools
    /// existed (no or corrupt index) is the single primary entry.
    fn load_pool(&self, reference: &CredentialReference) -> (KeyPoolDocument, Vec<PooledKey>) {
        let stored = self
            .secrets
            .get_provider_key(&Self::index_id(reference), &reference.binding)
            .as_deref()
            .and_then(parse_key_pool_document);
        let document = stored.unwrap_or_else(|| KeyPoolDocument {
            entries: vec![PoolEntryMetadata {
                id: PRIMARY_ENTRY_ID.to_owned(),
                label: "Key 1".to_owned(),
                added_at: 0,
            }],
            ..KeyPoolDocument::default()
        });
        let mut entries = Vec::new();
        let mut keys = Vec::new();
        for entry in document.entries {
            if let Some(key) = self.read_entry_key(reference, &entry.id) {
                keys.push(PooledKey { id: entry.id.clone(), key });
                entries.push(entry);
            }
        }
        (KeyPoolDocument { entries, ..document }, keys)
    }

    fn assert_pool(reference: &CredentialReference) -> Result<(), String> {
        if pool_supported(&reference.provider_id) {
            Ok(())
        } else {
            Err("This Web Search provider does not support multiple API keys.".to_owned())
        }
    }

    fn write_index(
        &self,
        reference: &CredentialReference,
        document: &KeyPoolDocument,
        is_current: IsCurrent<'_>,
    ) -> Result<(), String> {
        self.secrets.set_provider_key(
            &Self::index_id(reference),
            &serialize_key_pool_document(document),
            &reference.binding,
            is_current,
        )
    }

    /// `read`: a pool-capable provider's single-key view is its first existing key.
    pub fn read(&self, reference: &CredentialReference) -> Option<String> {
        if !pool_supported(&reference.provider_id) {
            return self.read_primary(reference);
        }
        let _idle = self.queue();
        self.load_pool(reference).1.into_iter().next().map(|key| key.key)
    }

    /// `has`.
    pub fn has(&self, reference: &CredentialReference) -> bool {
        self.read(reference).is_some()
    }

    /// `set` with no mutation guard.
    pub fn set(&self, reference: &CredentialReference, key: &Value) -> Result<(), String> {
        self.set_guarded(reference, key, &always_current)
    }

    /// `set`: replace the provider's key; for a pool, (re)add the primary slot at the front.
    pub fn set_guarded(
        &self,
        reference: &CredentialReference,
        key: &Value,
        is_current: IsCurrent<'_>,
    ) -> Result<(), String> {
        let normalized = normalize_web_search_credential(key)?;
        if !pool_supported(&reference.provider_id) {
            return self.secrets.set_provider_key(&reference.secret_id, &normalized, &reference.binding, is_current);
        }
        let _serial = self.queue();
        let (document, _) = self.load_pool(reference);
        self.secrets.set_provider_key(&reference.secret_id, &normalized, &reference.binding, is_current)?;
        if document.entries.iter().any(|entry| entry.id == PRIMARY_ENTRY_ID) {
            return Ok(());
        }
        let mut entries = vec![PoolEntryMetadata {
            id: PRIMARY_ENTRY_ID.to_owned(),
            label: "Key 1".to_owned(),
            added_at: (self.now)(),
        }];
        entries.extend(document.entries.iter().cloned());
        entries.truncate(MAX_KEY_POOL_ENTRIES);
        self.write_index(reference, &KeyPoolDocument { entries, ..document }, is_current)
    }

    /// `remove` with no mutation guard.
    pub fn remove(&self, reference: &CredentialReference) -> Result<(), String> {
        self.remove_guarded(reference, &always_current)
    }

    /// `remove`: erase every slot of the provider (the whole pool family without trusting the
    /// index), and the legacy Exa slot.
    pub fn remove_guarded(&self, reference: &CredentialReference, is_current: IsCurrent<'_>) -> Result<(), String> {
        let _serial = pool_supported(&reference.provider_id).then(|| self.queue());
        if pool_supported(&reference.provider_id) {
            self.secrets.delete_key_family(&reference.secret_id, is_current)?;
        } else {
            self.secrets.delete_key(&reference.secret_id, is_current)?;
        }
        if let Some(legacy) = reference.legacy_secret_id {
            self.secrets.delete_key(legacy, is_current)?;
        }
        Ok(())
    }

    /// `listPool`: the non-secret index of the keys that currently exist.
    pub fn list_pool(&self, reference: &CredentialReference) -> Result<KeyPoolDocument, String> {
        Self::assert_pool(reference)?;
        let _idle = self.queue();
        Ok(self.load_pool(reference).0)
    }

    /// `readPool` (main-only): every existing key in index order.
    pub fn read_pool(&self, reference: &CredentialReference) -> KeyPool {
        if !pool_supported(&reference.provider_id) {
            let keys = self
                .read_primary(reference)
                .map(|key| vec![PooledKey { id: PRIMARY_ENTRY_ID.to_owned(), key }])
                .unwrap_or_default();
            return KeyPool { strategy: KeyPoolStrategy::Ordered, keys };
        }
        let _idle = self.queue();
        let (document, keys) = self.load_pool(reference);
        KeyPool { strategy: document.strategy, keys }
    }

    /// `addPoolKey` with no mutation guard.
    pub fn add_pool_key(
        &self,
        reference: &CredentialReference,
        key: &Value,
        label: Option<&str>,
    ) -> Result<KeyPoolDocument, String> {
        self.add_pool_key_guarded(reference, key, label, &always_current)
    }

    /// `addPoolKey`: refuses a ninth key and a duplicate; the first key takes the primary slot.
    pub fn add_pool_key_guarded(
        &self,
        reference: &CredentialReference,
        key: &Value,
        label: Option<&str>,
        is_current: IsCurrent<'_>,
    ) -> Result<KeyPoolDocument, String> {
        Self::assert_pool(reference)?;
        let normalized = normalize_web_search_credential(key)?;
        let _serial = self.queue();
        let (document, keys) = self.load_pool(reference);
        if document.entries.len() >= MAX_KEY_POOL_ENTRIES {
            return Err(format!("A Web Search key pool holds at most {MAX_KEY_POOL_ENTRIES} keys."));
        }
        if keys.iter().any(|existing| existing.key == normalized) {
            return Err("This API key is already in the pool.".to_owned());
        }
        let primary_free = !document.entries.iter().any(|entry| entry.id == PRIMARY_ENTRY_ID);
        let mut entry_id = if primary_free { PRIMARY_ENTRY_ID.to_owned() } else { (self.create_entry_id)() };
        if !is_entry_id(&entry_id) || document.entries.iter().any(|entry| entry.id == entry_id) {
            entry_id = default_entry_id();
        }
        let mut next = document.clone();
        next.entries.push(PoolEntryMetadata {
            id: entry_id.clone(),
            label: normalize_label(label, &format!("Key {}", document.entries.len() + 1)),
            added_at: (self.now)(),
        });
        let secret_id = web_search_entry_secret_id(&reference.secret_id, &entry_id)
            .ok_or_else(|| "That API key is no longer in the pool.".to_owned())?;
        self.secrets.set_provider_key(&secret_id, &normalized, &reference.binding, is_current)?;
        self.write_index(reference, &next, is_current)?;
        Ok(next)
    }

    /// `removePoolKey` with no mutation guard.
    pub fn remove_pool_key(&self, reference: &CredentialReference, entry_id: &str) -> Result<KeyPoolDocument, String> {
        self.remove_pool_key_guarded(reference, entry_id, &always_current)
    }

    /// `removePoolKey`: publishes the smaller index before deleting the key, so an interrupted
    /// removal leaves an unreferenced secret, never a dangling entry.
    pub fn remove_pool_key_guarded(
        &self,
        reference: &CredentialReference,
        entry_id: &str,
        is_current: IsCurrent<'_>,
    ) -> Result<KeyPoolDocument, String> {
        Self::assert_pool(reference)?;
        let _serial = self.queue();
        let (document, _) = self.load_pool(reference);
        if !is_entry_id(entry_id) || !document.entries.iter().any(|entry| entry.id == entry_id) {
            return Err("That API key is no longer in the pool.".to_owned());
        }
        let mut next = document;
        next.entries.retain(|entry| entry.id != entry_id);
        self.write_index(reference, &next, is_current)?;
        if let Some(secret_id) = web_search_entry_secret_id(&reference.secret_id, entry_id) {
            self.secrets.delete_key(&secret_id, is_current)?;
        }
        if entry_id == PRIMARY_ENTRY_ID
            && let Some(legacy) = reference.legacy_secret_id
        {
            self.secrets.delete_key(legacy, is_current)?;
        }
        Ok(next)
    }

    /// `reorderPool` with no mutation guard.
    pub fn reorder_pool(
        &self,
        reference: &CredentialReference,
        ordered_ids: &[String],
    ) -> Result<KeyPoolDocument, String> {
        self.reorder_pool_guarded(reference, ordered_ids, &always_current)
    }

    /// `reorderPool`: the new order must be an exact permutation of the saved keys.
    pub fn reorder_pool_guarded(
        &self,
        reference: &CredentialReference,
        ordered_ids: &[String],
        is_current: IsCurrent<'_>,
    ) -> Result<KeyPoolDocument, String> {
        Self::assert_pool(reference)?;
        let _serial = self.queue();
        let (document, _) = self.load_pool(reference);
        let entries = reorder_entries(&document.entries, ordered_ids, |entry| entry.id.clone())
            .ok_or_else(|| "The key order no longer matches the saved keys.".to_owned())?;
        let next = KeyPoolDocument { entries, ..document };
        self.write_index(reference, &next, is_current)?;
        Ok(next)
    }

    /// `setPoolStrategy` with no mutation guard.
    pub fn set_pool_strategy(
        &self,
        reference: &CredentialReference,
        strategy: &str,
    ) -> Result<KeyPoolDocument, String> {
        self.set_pool_strategy_guarded(reference, strategy, &always_current)
    }

    /// `setPoolStrategy`.
    pub fn set_pool_strategy_guarded(
        &self,
        reference: &CredentialReference,
        strategy: &str,
        is_current: IsCurrent<'_>,
    ) -> Result<KeyPoolDocument, String> {
        Self::assert_pool(reference)?;
        let strategy = match strategy {
            "ordered" => KeyPoolStrategy::Ordered,
            "round-robin" => KeyPoolStrategy::RoundRobin,
            _ => return Err("Unknown Web Search key rotation strategy.".to_owned()),
        };
        let _serial = self.queue();
        let (document, _) = self.load_pool(reference);
        let next = KeyPoolDocument { strategy, ..document };
        self.write_index(reference, &next, is_current)?;
        Ok(next)
    }
}
