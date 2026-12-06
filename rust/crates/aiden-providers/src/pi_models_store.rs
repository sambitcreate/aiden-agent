//! The durable pi.dev catalog cache: `main/services/pi-models-store.ts` (286 lines).
//!
//! Device-local, non-secret, owned by one publication queue per provider. A rejected write is
//! retired (or its reads quarantined when cleanup also fails) before another publisher may write,
//! and cleanup can never erase a newer catalog. The file is `userData/pi-provider-models.json`,
//! mode 0600, 32 MiB, with the TS document shape and field order.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_fs::{DataStore, DataStoreOptions, PublicationReceipt, PublicationState, SerialQueue, StoreError};
use aiden_json::{Object, Value};

use crate::pi_remote_catalog::{CancelToken, ModelsStoreEntry, Persist, PiError, Publication, parse_pi_remote_catalog};

/// `pi-provider-models.json`.
pub const PI_MODELS_STORE_FILE: &str = "pi-provider-models.json";
/// `MAX_STORE_BYTES`.
pub const MAX_STORE_BYTES: u64 = 32 * 1024 * 1024;
/// `MAX_STORED_PROVIDERS`.
pub const MAX_STORED_PROVIDERS: usize = 256;

/// The JSON document the file holds (`{ version: 1, entries }`).
pub type PiModelsDocument = Value;

/// A stored entry serialized the way TS writes it: `models`, then `checkedAt`, `lastModified`,
/// `etag` when present.
pub fn entry_to_value(entry: &ModelsStoreEntry) -> Value {
    let mut object = Object::new();
    object.insert(
        "models",
        Value::Array(entry.models.iter().filter_map(|model| aiden_json::to_value(model).ok()).collect()),
    );
    if let Some(checked_at) = entry.checked_at {
        object.insert("checkedAt", Value::Number(checked_at as f64));
    }
    if let Some(last_modified) = entry.last_modified {
        object.insert("lastModified", Value::Number(last_modified as f64));
    }
    if let Some(etag) = &entry.etag {
        object.insert("etag", Value::from(etag.as_str()));
    }
    Value::Object(object)
}

/// A stored entry parsed from its JSON form. Unknown fields are ignored; `models` is not
/// validated here (the document normalizer does that).
pub fn entry_from_value(value: &Value) -> Option<ModelsStoreEntry> {
    let object = value.as_object()?;
    let models = object.get("models")?.as_array()?;
    let models = models.iter().filter_map(|model| aiden_json::from_value(model.clone()).ok()).collect();
    Some(ModelsStoreEntry {
        models,
        checked_at: timestamp(object.get("checkedAt")),
        last_modified: timestamp(object.get("lastModified")),
        etag: object.get("etag").and_then(Value::as_str).map(str::to_owned),
    })
}

fn timestamp(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_f64()?;
    if number.is_finite() && number.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&number) {
        Some(number as i64)
    } else {
        None
    }
}

fn object(value: &Value) -> Option<&Object> {
    value.as_object()
}

/// `validProviderId`: `^[a-z0-9][a-z0-9._:-]{0,127}$` (case-insensitive).
pub fn valid_provider_id(provider_id: &str) -> bool {
    let count = provider_id.encode_utf16().count();
    if count == 0 || count > 128 {
        return false;
    }
    let mut chars = provider_id.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

/// `normalizePiModelsDocument`: keep only safe provider ids and parseable catalogs, drop unsafe
/// validators, and always report `version: 1`.
pub fn normalize_pi_models_document(value: &Value) -> PiModelsDocument {
    let document = object(value);
    let source = object(document.and_then(|d| d.get("entries")).unwrap_or(&Value::Null));
    let mut entries = Object::new();
    for (provider_id, raw_entry) in source.iter().flat_map(|s| s.iter()).take(MAX_STORED_PROVIDERS) {
        if !valid_provider_id(provider_id) {
            continue;
        }
        let Some(entry) = object(raw_entry) else { continue };
        let Some(models_value) = entry.get("models").and_then(Value::as_array) else { continue };
        let policy = crate::pi_remote_catalog::CatalogPolicy { allow_empty_base_url: true, ..Default::default() };
        let Ok(models) = parse_pi_remote_catalog(provider_id, &Value::Array(models_value.clone()), &policy) else {
            continue;
        };
        let normalized = ModelsStoreEntry {
            models,
            checked_at: timestamp(entry.get("checkedAt")),
            last_modified: timestamp(entry.get("lastModified")),
            etag: entry
                .get("etag")
                .and_then(Value::as_str)
                .filter(|etag| etag.encode_utf16().count() <= 512 && !etag.contains(['\r', '\n']))
                .map(str::to_owned),
        };
        entries.insert(provider_id.as_str(), entry_to_value(&normalized));
    }
    let mut document = Object::new();
    document.insert("version", Value::Number(1.0));
    document.insert("entries", Value::Object(entries));
    Value::Object(document)
}

/// `safePiModelsDocument`: a document is safe when normalization is byte-identical.
pub fn safe_pi_models_document(value: &Value) -> bool {
    aiden_json::to_string(&normalize_pi_models_document(value)) == aiden_json::to_string(value)
}

fn entries_of(document: &PiModelsDocument) -> Object {
    document.get("entries").and_then(Value::as_object).cloned().unwrap_or_default()
}

/// The catalog backing store: one `DataStore` document, with the Azure provider rename applied on
/// read and delete so the old identity cannot come back.
pub struct PiModelsBackingStore {
    store: Arc<DataStore<PiModelsDocument>>,
}

impl std::fmt::Debug for PiModelsBackingStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PiModelsBackingStore")
    }
}

impl PiModelsBackingStore {
    /// A backing store over an already configured `DataStore`.
    pub fn new(store: Arc<DataStore<PiModelsDocument>>) -> Self {
        Self { store }
    }

    /// The production store: `userData/pi-provider-models.json`, mode 0600, normalized and
    /// safety-checked on every read and write.
    pub fn production(root: Arc<dyn Fn() -> PathBuf + Send + Sync>) -> Self {
        let options = DataStoreOptions::<PiModelsDocument> {
            max_bytes: Some(MAX_STORE_BYTES),
            file_mode: Some(0o600),
            normalize: Some(Arc::new(normalize_pi_models_document)),
            is_safe: Some(Arc::new(safe_pi_models_document)),
            ..Default::default()
        };
        Self::new(Arc::new(DataStore::new(
            PI_MODELS_STORE_FILE,
            normalize_pi_models_document(&Value::Object(Object::new())),
            root,
            options,
        )))
    }

    /// The underlying document store (for a fresh disk reader in tests).
    pub fn data_store(&self) -> Arc<DataStore<PiModelsDocument>> {
        Arc::clone(&self.store)
    }

    fn migrate_azure(&self) -> Result<(), PiError> {
        if !entries_of(&self.store.load().map_err(store_error)?).contains_key("azure-openai-responses") {
            return Ok(());
        }
        self.store
            .mutate(|document| {
                let mut entries = entries_of(document);
                let legacy = entries.get("azure-openai-responses").cloned();
                if let Some(legacy) = legacy {
                    if !entries.contains_key("azure") {
                        let mut migrated = entry_from_value(&legacy).unwrap_or_default();
                        for model in &mut migrated.models {
                            model.provider = "azure".to_owned();
                        }
                        entries.insert("azure", entry_to_value(&migrated));
                    }
                    entries.remove("azure-openai-responses");
                }
                let mut next = Object::new();
                next.insert("version", Value::Number(1.0));
                next.insert("entries", Value::Object(entries));
                *document = Value::Object(next);
                Ok(())
            })
            .map_err(store_error)
    }
}

fn store_error(error: StoreError) -> PiError {
    PiError::new(error.to_string())
}

impl CatalogBacking for PiModelsBackingStore {
    fn read(&self, provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError> {
        if !valid_provider_id(provider_id) {
            return Err(PiError::new("Invalid provider model catalog identifier."));
        }
        if provider_id == "azure" {
            self.migrate_azure()?;
        }
        let document = self.store.load().map_err(store_error)?;
        Ok(entries_of(&document).get(provider_id).and_then(entry_from_value))
    }

    fn write(
        &self,
        provider_id: &str,
        entry: &ModelsStoreEntry,
        mut receipt: Option<&mut PublicationReceipt>,
    ) -> Result<(), PiError> {
        if let Some(receipt) = receipt.as_deref_mut() {
            receipt.state = PublicationState::NotPublished;
        }
        if !valid_provider_id(provider_id) {
            return Err(PiError::new("Invalid provider model catalog identifier."));
        }
        let entry = entry_to_value(entry);
        self.store
            .update(
                |document| {
                    let mut entries = entries_of(document);
                    entries.insert(provider_id, entry.clone());
                    let mut next = Object::new();
                    next.insert("version", Value::Number(1.0));
                    next.insert("entries", Value::Object(entries));
                    *document = Value::Object(next);
                    Ok(())
                },
                &|| true,
                receipt,
            )
            .map_err(store_error)
    }

    fn delete(&self, provider_id: &str, mut receipt: Option<&mut PublicationReceipt>) -> Result<(), PiError> {
        if provider_id == "azure" {
            self.migrate_azure()?;
        }
        if let Some(receipt) = receipt.as_deref_mut() {
            receipt.state = PublicationState::NotPublished;
        }
        if !valid_provider_id(provider_id) {
            return Err(PiError::new("Invalid provider model catalog identifier."));
        }
        self.store
            .update(
                |document| {
                    let mut entries = entries_of(document);
                    entries.remove(provider_id);
                    let mut next = Object::new();
                    next.insert("version", Value::Number(1.0));
                    next.insert("entries", Value::Object(entries));
                    *document = Value::Object(next);
                    Ok(())
                },
                &|| true,
                receipt,
            )
            .map_err(store_error)
    }
}

/// A raw store the owned queue writes through (memory fakes and the `DataStore` adapter).
pub trait CatalogBacking: Send + Sync {
    /// `backing.read(id)`.
    fn read(&self, provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError>;
    /// `backing.write(id, entry, receipt)`.
    fn write(
        &self,
        provider_id: &str,
        entry: &ModelsStoreEntry,
        receipt: Option<&mut PublicationReceipt>,
    ) -> Result<(), PiError>;
    /// `backing.delete(id, receipt)`.
    fn delete(&self, provider_id: &str, receipt: Option<&mut PublicationReceipt>) -> Result<(), PiError>;
}

/// `canPublish`: revalidates ownership before and after a publication.
pub type CanPublish<'a> = &'a (dyn Fn() -> Result<bool, PiError> + Send + Sync);
/// `isCurrent`: whether this attempt still owns the provider.
pub type IsCurrent<'a> = &'a (dyn Fn() -> bool + Send + Sync);

/// `ProviderModelsStore`: one provider's slice of the cache.
pub trait ProviderCatalogStore: Send + Sync {
    /// `read()`.
    fn read(&self) -> Result<Option<ModelsStoreEntry>, PiError>;
    /// `write(entry)`.
    fn write(&self, entry: ModelsStoreEntry) -> Result<(), PiError>;
    /// `delete()`.
    fn delete(&self) -> Result<(), PiError>;
    /// `publish(publication, canPublish, isCurrent)`.
    fn publish(
        &self,
        publication: Publication,
        can_publish: CanPublish<'_>,
        is_current: IsCurrent<'_>,
    ) -> Result<bool, PiError>;
}

/// `ModelsStore`: the whole cache, used by the registry for hydration and by offline readers.
pub trait ModelsCatalogStore: Send + Sync {
    /// `read(id, options)`.
    fn read(&self, provider_id: &str, signal: Option<&CancelToken>) -> Result<Option<ModelsStoreEntry>, PiError>;
    /// `write(id, entry, options)`.
    fn write(&self, provider_id: &str, entry: ModelsStoreEntry, signal: Option<&CancelToken>) -> Result<(), PiError>;
    /// `delete(id, options)`.
    fn delete(&self, provider_id: &str, signal: Option<&CancelToken>) -> Result<(), PiError>;
}

/// The empty entry a failed retirement leaves behind. It must read as no catalog: a hydrated
/// account catalog replaces the shipped baseline, so an empty one would list nothing.
fn is_retirement_tombstone(entry: &ModelsStoreEntry) -> bool {
    entry.models.is_empty() && entry.checked_at.is_none() && entry.last_modified.is_none()
}

/// One provider's slice, sharing the owner's queue and quarantine set.
pub struct ProviderModelsStore {
    provider_id: String,
    owner: Arc<OwnedStoreInner>,
}

impl std::fmt::Debug for ProviderModelsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderModelsStore").field("provider_id", &self.provider_id).finish()
    }
}

impl ProviderCatalogStore for ProviderModelsStore {
    fn read(&self) -> Result<Option<ModelsStoreEntry>, PiError> {
        self.owner.read(&self.provider_id, None)
    }
    fn write(&self, entry: ModelsStoreEntry) -> Result<(), PiError> {
        self.owner.write(&self.provider_id, entry, None)
    }
    fn delete(&self) -> Result<(), PiError> {
        self.owner.delete(&self.provider_id, None)
    }
    fn publish(
        &self,
        publication: Publication,
        can_publish: CanPublish<'_>,
        is_current: IsCurrent<'_>,
    ) -> Result<bool, PiError> {
        self.owner.publish(&self.provider_id, publication, can_publish, is_current)
    }
}

/// The whole cache view (`ownedStore.modelsStore`).
pub struct OwnedModelsStore {
    owner: Arc<OwnedStoreInner>,
}

impl ModelsCatalogStore for OwnedModelsStore {
    fn read(&self, provider_id: &str, signal: Option<&CancelToken>) -> Result<Option<ModelsStoreEntry>, PiError> {
        self.owner.read(provider_id, signal)
    }
    fn write(&self, provider_id: &str, entry: ModelsStoreEntry, signal: Option<&CancelToken>) -> Result<(), PiError> {
        self.owner.write(provider_id, entry, signal)
    }
    fn delete(&self, provider_id: &str, signal: Option<&CancelToken>) -> Result<(), PiError> {
        self.owner.delete(provider_id, signal)
    }
}

struct OwnedStoreInner {
    backing: Arc<dyn CatalogBacking>,
    tails: Mutex<HashMap<String, Arc<SerialQueue>>>,
    quarantined: Mutex<HashSet<String>>,
}

impl OwnedStoreInner {
    fn queue_for(&self, provider_id: &str) -> Arc<SerialQueue> {
        let mut tails = self.tails.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(tails.entry(provider_id.to_owned()).or_default())
    }
    fn quarantined(&self, provider_id: &str) -> bool {
        self.quarantined.lock().unwrap_or_else(PoisonError::into_inner).contains(provider_id)
    }
    fn quarantine(&self, provider_id: &str) {
        self.quarantined.lock().unwrap_or_else(PoisonError::into_inner).insert(provider_id.to_owned());
    }
    fn unquarantine(&self, provider_id: &str) {
        self.quarantined.lock().unwrap_or_else(PoisonError::into_inner).remove(provider_id);
    }

    fn read(&self, provider_id: &str, signal: Option<&CancelToken>) -> Result<Option<ModelsStoreEntry>, PiError> {
        let queue = self.queue_for(provider_id);
        queue.run(|| {
            if let Some(signal) = signal {
                signal.check()?;
            }
            if self.quarantined(provider_id) {
                return Ok(None);
            }
            let entry = self.backing.read(provider_id)?;
            Ok(entry.filter(|entry| !is_retirement_tombstone(entry)))
        })
    }

    fn write(&self, provider_id: &str, entry: ModelsStoreEntry, signal: Option<&CancelToken>) -> Result<(), PiError> {
        let queue = self.queue_for(provider_id);
        queue.run(|| {
            if let Some(signal) = signal {
                signal.check()?;
            }
            self.backing.write(provider_id, &entry, None)?;
            self.unquarantine(provider_id);
            Ok(())
        })
    }

    fn delete(&self, provider_id: &str, signal: Option<&CancelToken>) -> Result<(), PiError> {
        let queue = self.queue_for(provider_id);
        queue.run(|| {
            if let Some(signal) = signal {
                signal.check()?;
            }
            self.backing.delete(provider_id, None)?;
            self.unquarantine(provider_id);
            Ok(())
        })
    }

    fn retire(&self, provider_id: &str) -> Result<(), PiError> {
        self.quarantine(provider_id);
        match self.backing.delete(provider_id, None) {
            Ok(()) => {}
            Err(delete_error) => match self.backing.write(provider_id, &ModelsStoreEntry::default(), None) {
                Ok(()) => {}
                Err(fallback_error) => {
                    return Err(PiError {
                        name: "CatalogPublicationError".to_owned(),
                        message: "Could not retire an obsolete model catalog.".to_owned(),
                        cause: Some(Box::new(PiError::with_cause(delete_error.message.clone(), fallback_error))),
                    });
                }
            },
        }
        self.unquarantine(provider_id);
        Ok(())
    }

    fn publish(
        &self,
        provider_id: &str,
        publication: Publication,
        can_publish: CanPublish<'_>,
        is_current: IsCurrent<'_>,
    ) -> Result<bool, PiError> {
        let queue = self.queue_for(provider_id);
        queue.run(|| {
            if !is_current() || !can_publish()? || !is_current() {
                return Ok(false);
            }
            let Publication { persist, update } = publication;
            let snapshot = persist.clone();
            let mut accepted = false;
            let mut failed = false;
            let mut failure: Option<PiError> = None;
            let mut receipt = PublicationReceipt { state: PublicationState::Uncertain };
            let result = match &snapshot {
                Persist::Delete => self.backing.delete(provider_id, Some(&mut receipt)),
                Persist::Entry(entry) => self.backing.write(provider_id, entry, Some(&mut receipt)),
                Persist::Unchanged => Ok(()),
            };
            let post_write = result.and_then(|()| {
                if !is_current() {
                    return Ok(false);
                }
                let ok = can_publish()?;
                Ok(ok && is_current())
            });
            match post_write {
                Ok(ok) => accepted = ok,
                Err(error) => {
                    failed = true;
                    failure = Some(error);
                }
            }
            let mut preserve_previous = false;
            if failed && receipt.state == PublicationState::NotPublished {
                preserve_previous = is_current() && can_publish().unwrap_or(false) && is_current();
            }
            if !accepted && !preserve_previous && !matches!(snapshot, Persist::Unchanged) {
                match self.retire(provider_id) {
                    Ok(()) => {}
                    Err(cleanup) => {
                        if let Some(failure) = failure {
                            return Err(PiError {
                                name: "CatalogPublicationError".to_owned(),
                                message: "Catalog publication and retirement failed.".to_owned(),
                                cause: Some(Box::new(failure)),
                            });
                        }
                        return Err(cleanup);
                    }
                }
            }
            if let Some(failure) = failure {
                return Err(failure);
            }
            if !accepted {
                return Ok(false);
            }
            if !matches!(snapshot, Persist::Unchanged) {
                self.unquarantine(provider_id);
            }
            if let Some(update) = update {
                update();
            }
            Ok(true)
        })
    }
}

/// `createOwnedPiModelsStore`: every reader, writer and publisher shares one queue slot per
/// provider; a rejected publication retires its entry (or quarantines reads) before the next
/// publisher can write.
pub struct OwnedPiModelsStore {
    inner: Arc<OwnedStoreInner>,
}

impl OwnedPiModelsStore {
    /// Owns `backing`.
    pub fn new(backing: Arc<dyn CatalogBacking>) -> Self {
        Self {
            inner: Arc::new(OwnedStoreInner {
                backing,
                tails: Mutex::new(HashMap::new()),
                quarantined: Mutex::new(HashSet::new()),
            }),
        }
    }
    /// `owned.modelsStore`.
    pub fn models_store(&self) -> Arc<dyn ModelsCatalogStore> {
        Arc::new(OwnedModelsStore { owner: Arc::clone(&self.inner) })
    }
    /// `owned.providerStore(id)`.
    pub fn provider_store(&self, provider_id: &str) -> Arc<dyn ProviderCatalogStore> {
        Arc::new(ProviderModelsStore { provider_id: provider_id.to_owned(), owner: Arc::clone(&self.inner) })
    }
    /// Operations queued behind the running one for `provider_id` (a test seam for the call
    /// order `serialized` guarantees).
    pub fn queued_operations(&self, provider_id: &str) -> u64 {
        self.inner.queue_for(provider_id).waiting()
    }
}

/// Where a fresh production cache lives (`userData`).
pub fn user_data_root(directory: PathBuf) -> Arc<dyn Fn() -> PathBuf + Send + Sync> {
    Arc::new(move || directory.clone())
}

/// A provider store factory the refresh service and the refresher share.
pub type ProviderStoreFactory = Arc<dyn Fn(&str) -> Arc<dyn ProviderCatalogStore> + Send + Sync>;

/// A models-store provider factory for registry hydration.
pub type ModelsStoreHandle = Arc<dyn ModelsCatalogStore>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_ids_are_bounded_and_safe() {
        assert!(valid_provider_id("opencode-go"));
        assert!(valid_provider_id("custom:google"));
        assert!(!valid_provider_id("../unsafe"));
        assert!(!valid_provider_id(""));
        assert!(!valid_provider_id("a\n"));
    }
}
