//! Port of `main/services/secrets.ts`: per-provider API keys in `<userData>/provider-keys.json`,
//! a JSON object of id -> base64 `safeStorage` ciphertext, written pretty (2 spaces, no trailing
//! newline) with mode 0600. Keys never leave this module except to the caller that asked.
//!
//! - Bound keys: `__aiden_internal_provider_binding_v1__:<id>` holds the encrypted
//!   [`ProviderConnection::binding`]; [`ProviderKeyStore::get_provider_key`] releases a key only for
//!   its exact binding.
//! - Quarantine slots keep rotated or pre-binding keys recoverable without ever sending them.
//! - The parsed map is cached on `dev:ino:size:mtime_ns:ctime_ns`, so per-request checks stat
//!   instead of re-reading; any rewrite changes the stamp.
//! - One mutation at a time (the TS serial queue); reads wait for the queue to drain.
//! - Unknown entries (ids or shapes from a newer Electron build) are kept on rewrite.

use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{IdSource, RandomIds};
use aiden_json::{Object, Value};
use zeroize::Zeroizing;

use crate::durable::{AtomicWrite, read_regular_utf8, write_file_atomic};
use crate::secret_map::{
    PROVIDER_LEGACY_QUARANTINE_BINDING_PREFIX, PROVIDER_LEGACY_QUARANTINE_KEY_PREFIX, SecretEntryPair, SecretKeyMap,
    bind_secret_entry_if_unbound, delete_secret_key_entry, delete_secret_key_family, move_secret_entry_pair_if_vacant,
    move_secret_entry_with_binding_if_vacant, parse_secret_key_map, secret_key_entry, set_secret_key_entry,
    swap_secret_entry_pairs,
};
use crate::stored_secrets::{mask_while_saving, remember_stored_secrets, retain_stored_secrets};
use crate::{Cipher, MAX_PROVIDER_KEY_LENGTH, SecretsError, SecureStorage, node_base64};

/// The file name under userData.
pub const FILE: &str = "provider-keys.json";
/// Binding slot prefix.
pub const PROVIDER_BINDING_PREFIX: &str = "__aiden_internal_provider_binding_v1__:";
/// Endpoint-rotation quarantine key slot prefix.
pub const PROVIDER_QUARANTINE_KEY_PREFIX: &str = "__aiden_internal_provider_quarantine_key_v1__:";
/// Endpoint-rotation quarantine binding slot prefix.
pub const PROVIDER_QUARANTINE_BINDING_PREFIX: &str = "__aiden_internal_provider_quarantine_binding_v1__:";
/// The binding written for a quarantined pre-binding key.
pub const LEGACY_UNBOUND_PROVIDER_BINDING: &str = "__aiden_legacy_unbound_provider_key_v1__";

/// `ProviderConnection` (`provider-key-policy.ts`): what a saved key is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConnection {
    /// Provider id.
    pub id: String,
    /// `openai` or `anthropic`.
    pub kind: String,
    /// Base URL including the version segment.
    pub base_url: String,
    /// Whether the endpoint needs a key.
    pub needs_key: bool,
}

impl ProviderConnection {
    /// `JSON.stringify(providerConnectionSnapshot(provider))`: the binding string every caller
    /// passes to [`ProviderKeyStore::get_provider_key`].
    pub fn binding(&self) -> String {
        let mut object = Object::new();
        object.insert("id", Value::from(self.id.as_str()));
        object.insert("kind", Value::from(self.kind.as_str()));
        object.insert("baseUrl", Value::from(self.base_url.as_str()));
        object.insert("needsKey", Value::from(self.needs_key));
        aiden_json::to_string(&Value::Object(object))
    }
}

/// `assertProviderCredentialLength` (`provider-credential-rotation-core.ts`).
pub fn assert_provider_credential_length(value: &str) -> Result<(), SecretsError> {
    if value.encode_utf16().count() > MAX_PROVIDER_KEY_LENGTH {
        return Err(SecretsError::msg(format!(
            "Provider API keys cannot exceed {MAX_PROVIDER_KEY_LENGTH} characters."
        )));
    }
    Ok(())
}

/// `logger.error("secrets", message, error)`.
pub type ErrorLog = Arc<dyn Fn(&str, &SecretsError) + Send + Sync>;
/// `invalidateBotRuntimeInventoryAuthority("provider_credential")`.
pub type PublishHook = Arc<dyn Fn() + Send + Sync>;

/// One alias migration (`migrateProviderKeysWithBindings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMigration {
    /// The old id.
    pub legacy_provider_id: String,
    /// The new id.
    pub provider_id: String,
    /// The binding the moved key gets.
    pub binding: String,
}

type Stamp = (u64, u64, u64, i128, i128);

/// The encrypted provider key store.
pub struct ProviderKeyStore {
    user_data: PathBuf,
    storage: SecureStorage,
    log: ErrorLog,
    on_publish: PublishHook,
    ids: Arc<dyn IdSource>,
    queue: Mutex<()>,
    cache: Mutex<Option<(Stamp, SecretKeyMap)>>,
}

fn always_current() -> bool {
    true
}

/// Whether an entry is one of the app's own records (a connection binding, a key-pool index, a
/// rotation journal) and not a key. Records are JSON objects with a `version`.
fn is_app_record(id: &str, value: &str) -> bool {
    [PROVIDER_BINDING_PREFIX, PROVIDER_QUARANTINE_BINDING_PREFIX, PROVIDER_LEGACY_QUARANTINE_BINDING_PREFIX]
        .iter()
        .any(|prefix| id.starts_with(prefix))
        || (value.starts_with('{') && aiden_json::parse(value).is_ok_and(|record| record.get("version").is_some()))
}

fn forget_changed_secrets(file: &Path, map: &SecretKeyMap) {
    retain_stored_secrets(file, |id| secret_key_entry(map, id));
}

fn assert_mutation_current(is_current: &dyn Fn() -> bool) -> Result<(), SecretsError> {
    if is_current() { Ok(()) } else { Err(SecretsError::msg("The renderer document is no longer active.")) }
}

impl ProviderKeyStore {
    /// A store over `<user_data>/provider-keys.json`.
    pub fn new(user_data: impl Into<PathBuf>, storage: SecureStorage) -> Self {
        Self {
            user_data: user_data.into(),
            storage,
            log: Arc::new(|_, _| {}),
            on_publish: Arc::new(|| {}),
            ids: Arc::new(RandomIds),
            queue: Mutex::new(()),
            cache: Mutex::new(None),
        }
    }

    /// Route read/migration failures to a logger (never given a secret).
    pub fn with_error_log(mut self, log: ErrorLog) -> Self {
        self.log = log;
        self
    }

    /// Run before and after every publication (Bot runtime authority fence).
    pub fn with_publish_hook(mut self, hook: PublishHook) -> Self {
        self.on_publish = hook;
        self
    }

    /// Ids for staged file names.
    pub fn with_ids(mut self, ids: Arc<dyn IdSource>) -> Self {
        self.ids = ids;
        self
    }

    /// The file path, creating userData.
    pub fn file_path(&self) -> Result<PathBuf, SecretsError> {
        std::fs::create_dir_all(&self.user_data)?;
        Ok(self.user_data.join(FILE))
    }

    fn serial(&self) -> MutexGuard<'_, ()> {
        self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn idle(&self) {
        drop(self.serial());
    }

    fn set_cache(&self, value: Option<(Stamp, SecretKeyMap)>) {
        *self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = value;
    }

    fn file_stamp(target: &Path) -> Result<Option<Stamp>, SecretsError> {
        let info = std::fs::symlink_metadata(target)?;
        if !info.is_file() {
            return Ok(None);
        }
        let mtime = i128::from(info.mtime()) * 1_000_000_000 + i128::from(info.mtime_nsec());
        let ctime = i128::from(info.ctime()) * 1_000_000_000 + i128::from(info.ctime_nsec());
        Ok(Some((info.dev(), info.ino(), info.size(), mtime, ctime)))
    }

    fn read_map(&self) -> Result<SecretKeyMap, SecretsError> {
        let result = (|| -> Result<SecretKeyMap, SecretsError> {
            let target = self.file_path()?;
            let stamp = Self::file_stamp(&target)?;
            if let Some(stamp) = stamp {
                let cache = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some((cached, map)) = cache.as_ref()
                    && *cached == stamp
                {
                    return Ok(map.clone());
                }
            }
            self.set_cache(None);
            let text = read_regular_utf8(&target)?;
            let value = aiden_json::parse(&text).map_err(|e| SecretsError::msg(e.to_string()))?;
            let map = parse_secret_key_map(&value)?;
            forget_changed_secrets(&target, &map);
            if let Some(stamp) = stamp {
                self.set_cache(Some((stamp, map.clone())));
            }
            Ok(map)
        })();
        match result {
            Ok(map) => Ok(map),
            Err(e) => {
                self.set_cache(None);
                if !e.is_not_found() {
                    return Err(e);
                }
                forget_changed_secrets(&self.user_data.join(FILE), &SecretKeyMap::new());
                Ok(SecretKeyMap::new())
            }
        }
    }

    fn write_map(&self, map: &SecretKeyMap, is_current: &dyn Fn() -> bool) -> Result<(), SecretsError> {
        let destination = self.file_path()?;
        self.set_cache(None);
        let text = aiden_json::to_string_pretty(&Value::Object(map.clone()));
        let hook = self.on_publish.clone();
        let mut before = || {
            assert_mutation_current(is_current)?;
            hook();
            Ok(())
        };
        let result = write_file_atomic(
            &destination,
            text.as_bytes(),
            self.ids.as_ref(),
            AtomicWrite { mode: 0o600, before_publish: &mut before, after_publish: &mut || {} },
        );
        self.set_cache(None);
        (self.on_publish)();
        // A failed directory flush after the rename still leaves the new keys readable.
        let flushed = result?;
        forget_changed_secrets(&destination, map);
        flushed.map_err(SecretsError::from)
    }

    fn decrypt_b64(&self, b64: &str) -> Result<Zeroizing<String>, SecretsError> {
        self.storage.decrypt_string(&node_base64::decode(b64))
    }

    fn encrypt_value(&self, value: &str) -> Result<String, SecretsError> {
        Ok(node_base64::encode(&self.storage.encrypt_string(value)?))
    }

    fn decrypted_entry(&self, map: &SecretKeyMap, id: &str) -> Result<Option<Zeroizing<String>>, SecretsError> {
        match secret_key_entry(map, id) {
            Some(b64) if !b64.is_empty() => {
                let value = self.decrypt_b64(b64)?;
                self.remember_secret(id, b64, &value);
                Ok(Some(value))
            }
            _ => Ok(None),
        }
    }

    /// Mask the key of entry `id` in this process's text while the file holds it.
    fn remember_secret(&self, id: &str, stored: &str, value: &str) {
        if !is_app_record(id, value) {
            remember_stored_secrets(&self.user_data.join(FILE), id, stored, [value]);
        }
    }

    /// `getKeyStrict`: absent keys are `None`; unreadable storage is an error.
    pub fn get_key_strict(&self, provider_id: &str) -> Result<Option<Zeroizing<String>>, SecretsError> {
        self.idle();
        let map = self.read_map()?;
        self.decrypted_entry(&map, provider_id)
    }

    /// `getKey`: failures are logged and read as absent.
    pub fn get_key(&self, provider_id: &str) -> Option<Zeroizing<String>> {
        match self.get_key_strict(provider_id) {
            Ok(key) => key,
            Err(e) => {
                (self.log)(&format!("Could not read key for provider {provider_id}"), &e);
                None
            }
        }
    }

    fn set_key_with_bound(
        &self,
        provider_id: &str,
        key: &str,
        max_length: usize,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), SecretsError> {
        let _serial = self.serial();
        assert_mutation_current(is_current)?;
        if key.encode_utf16().count() > max_length {
            return Err(SecretsError::msg(format!("Encrypted values cannot exceed {max_length} characters.")));
        }
        if !self.storage.is_encryption_available() {
            return Err(SecretsError::Unavailable(format!(
                "{} Cannot save the API key.",
                self.storage.unavailable_message()
            )));
        }
        let mut map = self.read_map()?;
        assert_mutation_current(is_current)?;
        let encrypted = self.encrypt_value(key)?;
        assert_mutation_current(is_current)?;
        set_secret_key_entry(&mut map, provider_id, &encrypted);
        // The new key is masked before the old one is not.
        let _saving = mask_while_saving([key]);
        self.write_map(&map, is_current)?;
        self.remember_secret(provider_id, &encrypted, key);
        Ok(())
    }

    /// `setKey`.
    pub fn set_key(&self, provider_id: &str, key: &str) -> Result<(), SecretsError> {
        self.set_key_with_bound(provider_id, key, MAX_PROVIDER_KEY_LENGTH, &always_current)
    }

    /// `setKey` with a mutation guard.
    pub fn set_key_guarded(
        &self,
        provider_id: &str,
        key: &str,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), SecretsError> {
        self.set_key_with_bound(provider_id, key, MAX_PROVIDER_KEY_LENGTH, is_current)
    }

    /// `setInternalKey`: internal durable records carry their own bound.
    pub fn set_internal_key(&self, provider_id: &str, value: &str, max_length: usize) -> Result<(), SecretsError> {
        self.set_key_with_bound(provider_id, value, max_length, &always_current)
    }

    /// `getProviderKey`: the key only when its stored binding equals `binding`.
    pub fn get_provider_key(&self, provider_id: &str, binding: &str) -> Option<Zeroizing<String>> {
        let result = (|| -> Result<Option<Zeroizing<String>>, SecretsError> {
            self.idle();
            let map = self.read_map()?;
            let stored = self.decrypted_entry(&map, &format!("{PROVIDER_BINDING_PREFIX}{provider_id}"))?;
            if stored.as_deref().map(String::as_str) != Some(binding) {
                return Ok(None);
            }
            self.decrypted_entry(&map, provider_id)
        })();
        match result {
            Ok(key) => key,
            Err(e) => {
                (self.log)(&format!("Could not read bound key for provider {provider_id}"), &e);
                None
            }
        }
    }

    /// `getOrBindLegacyProviderKey`: adopt a pre-binding key once, for an endpoint the caller has
    /// already constrained.
    pub fn get_or_bind_legacy_provider_key(&self, provider_id: &str, binding: &str) -> Option<Zeroizing<String>> {
        let result = (|| -> Result<Option<Zeroizing<String>>, SecretsError> {
            let _serial = self.serial();
            let mut map = self.read_map()?;
            let binding_id = format!("{PROVIDER_BINDING_PREFIX}{provider_id}");
            if map.contains_key(&binding_id) {
                let stored = self.decrypted_entry(&map, &binding_id)?;
                return if stored.as_deref().map(String::as_str) == Some(binding) {
                    self.decrypted_entry(&map, provider_id)
                } else {
                    Ok(None)
                };
            }
            let Some(key) = self.decrypted_entry(&map, provider_id)? else { return Ok(None) };
            assert_provider_credential_length(&key)?;
            let encrypted = self.encrypt_value(binding)?;
            if !bind_secret_entry_if_unbound(&mut map, provider_id, &binding_id, &encrypted) {
                return Ok(None);
            }
            self.write_map(&map, &always_current)?;
            Ok(Some(key))
        })();
        match result {
            Ok(key) => key,
            Err(e) => {
                (self.log)(&format!("Could not migrate legacy key for provider {provider_id}"), &e);
                None
            }
        }
    }

    /// `setProviderKey`: store a key with its binding.
    pub fn set_provider_key(&self, provider_id: &str, key: &str, binding: &str) -> Result<(), SecretsError> {
        self.set_provider_key_guarded(provider_id, key, binding, &always_current)
    }

    /// The keyed-provider "save": store `key` bound to `connection`. The desktop's provider dialog
    /// and onboarding call this; the stored key is released only for the same connection
    /// ([`Self::load`]).
    pub fn save(&self, connection: &ProviderConnection, key: &str) -> Result<(), SecretsError> {
        self.set_provider_key(&connection.id, key, &connection.binding())
    }

    /// [`Self::save`] with a mutation guard.
    pub fn save_guarded(
        &self,
        connection: &ProviderConnection,
        key: &str,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), SecretsError> {
        self.set_provider_key_guarded(&connection.id, key, &connection.binding(), is_current)
    }

    /// The keyed-provider "load": the key only when its stored binding is this exact connection.
    pub fn load(&self, connection: &ProviderConnection) -> Option<Zeroizing<String>> {
        self.get_provider_key(&connection.id, &connection.binding())
    }

    /// The keyed-provider "remove": drop the active key, its binding and every recovery quarantine
    /// so re-adding the same id starts keyless.
    pub fn remove(&self, provider_id: &str) -> Result<(), SecretsError> {
        self.delete_provider_key_with_quarantine(provider_id)
    }

    /// `setProviderKey` with a mutation guard.
    pub fn set_provider_key_guarded(
        &self,
        provider_id: &str,
        key: &str,
        binding: &str,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), SecretsError> {
        let _serial = self.serial();
        assert_mutation_current(is_current)?;
        assert_provider_credential_length(key)?;
        if !self.storage.is_encryption_available() {
            return Err(SecretsError::Unavailable(format!(
                "{} Cannot save the API key.",
                self.storage.unavailable_message()
            )));
        }
        let mut map = self.read_map()?;
        assert_mutation_current(is_current)?;
        let encrypted_key = self.encrypt_value(key)?;
        let encrypted_binding = self.encrypt_value(binding)?;
        assert_mutation_current(is_current)?;
        set_secret_key_entry(&mut map, provider_id, &encrypted_key);
        set_secret_key_entry(&mut map, &format!("{PROVIDER_BINDING_PREFIX}{provider_id}"), &encrypted_binding);
        let _saving = mask_while_saving([key]);
        self.write_map(&map, is_current)?;
        self.remember_secret(provider_id, &encrypted_key, key);
        Ok(())
    }

    /// `migrateProviderKeysWithBindings`: preflight every alias, then move and bind the whole
    /// unambiguous set in one publication. Conflicts leave the map untouched (`false`).
    pub fn migrate_provider_keys_with_bindings(&self, migrations: &[KeyMigration]) -> Result<bool, SecretsError> {
        let _serial = self.serial();
        let mut map = self.read_map()?;
        let mut source_targets: BTreeMap<&str, &str> = BTreeMap::new();
        let mut by_target: Vec<(&str, &str, Vec<&str>)> = Vec::new();
        for migration in migrations {
            if let Some(existing) = source_targets.get(migration.legacy_provider_id.as_str())
                && *existing != migration.provider_id
            {
                return Ok(false);
            }
            source_targets.insert(&migration.legacy_provider_id, &migration.provider_id);
            match by_target.iter_mut().find(|(id, _, _)| *id == migration.provider_id) {
                Some((_, binding, _)) if *binding != migration.binding => return Ok(false),
                Some((_, _, sources)) => sources.push(&migration.legacy_provider_id),
                None => {
                    by_target.push((&migration.provider_id, &migration.binding, vec![&migration.legacy_provider_id]))
                }
            }
        }
        let mut pending: Vec<(String, String, String, String)> = Vec::new();
        for (provider_id, binding, sources) in &by_target {
            let binding_id = format!("{PROVIDER_BINDING_PREFIX}{provider_id}");
            let present: Vec<&&str> = sources.iter().filter(|s| map.contains_key(s)).collect();
            if present.len() > 1 {
                return Ok(false);
            }
            if let Some(source) = present.first() {
                if secret_key_entry(&map, source).is_none()
                    || map.contains_key(provider_id)
                    || map.contains_key(&binding_id)
                {
                    return Ok(false);
                }
                pending.push(((**source).to_owned(), (*provider_id).to_owned(), binding_id, (*binding).to_owned()));
                continue;
            }
            let has_provider = map.contains_key(provider_id);
            let has_binding = map.contains_key(&binding_id);
            if !has_provider && !has_binding {
                continue;
            }
            if secret_key_entry(&map, provider_id).is_none() || secret_key_entry(&map, &binding_id).is_none() {
                return Ok(false);
            }
            if self.decrypted_entry(&map, &binding_id)?.as_deref().map(String::as_str) != Some(*binding) {
                return Ok(false);
            }
        }
        for (source, provider_id, binding_id, binding) in &pending {
            let encrypted = self.encrypt_value(binding)?;
            if !move_secret_entry_with_binding_if_vacant(
                &mut map,
                source,
                &SecretEntryPair::new(provider_id.as_str(), binding_id.as_str()),
                &encrypted,
            ) {
                return Err(SecretsError::msg("Provider credential aliases changed after migration preflight."));
            }
        }
        if !pending.is_empty() {
            self.write_map(&map, &always_current)?;
        }
        Ok(true)
    }

    /// `quarantineUnboundProviderKey`.
    pub fn quarantine_unbound_provider_key(&self, provider_id: &str) -> Result<(), SecretsError> {
        let _serial = self.serial();
        let mut map = self.read_map()?;
        if secret_key_entry(&map, provider_id).is_none_or(str::is_empty) {
            return Ok(());
        }
        if map.contains_key(&format!("{PROVIDER_BINDING_PREFIX}{provider_id}")) {
            return Ok(());
        }
        let quarantine = SecretEntryPair::new(
            format!("{PROVIDER_LEGACY_QUARANTINE_KEY_PREFIX}{provider_id}"),
            format!("{PROVIDER_LEGACY_QUARANTINE_BINDING_PREFIX}{provider_id}"),
        );
        let encrypted = self.encrypt_value(LEGACY_UNBOUND_PROVIDER_BINDING)?;
        if !move_secret_entry_with_binding_if_vacant(&mut map, provider_id, &quarantine, &encrypted) {
            return Err(SecretsError::msg(
                "A legacy provider key could not be quarantined without overwriting recovery data.",
            ));
        }
        self.write_map(&map, &always_current)
    }

    /// `reconcileProviderKeyQuarantine`: swap a matching quarantined key back, or move the active
    /// pair aside when the quarantine slot is vacant.
    pub fn reconcile_provider_key_quarantine(
        &self,
        provider_id: &str,
        desired_binding: Option<&str>,
    ) -> Result<(), SecretsError> {
        let _serial = self.serial();
        let mut map = self.read_map()?;
        let active = SecretEntryPair::new(provider_id, format!("{PROVIDER_BINDING_PREFIX}{provider_id}"));
        let quarantine = SecretEntryPair::new(
            format!("{PROVIDER_QUARANTINE_KEY_PREFIX}{provider_id}"),
            format!("{PROVIDER_QUARANTINE_BINDING_PREFIX}{provider_id}"),
        );
        let active_binding = self.decrypted_entry(&map, &active.binding_id)?;
        let quarantined_binding = self.decrypted_entry(&map, &quarantine.binding_id)?;
        if let Some(desired) = desired_binding
            && active_binding.as_deref().map(String::as_str) == Some(desired)
        {
            return Ok(());
        }
        let changed =
            if desired_binding.is_some() && quarantined_binding.as_deref().map(String::as_str) == desired_binding {
                swap_secret_entry_pairs(&mut map, &active, &quarantine)
            } else {
                move_secret_entry_pair_if_vacant(&mut map, &active, &quarantine)
            };
        if changed {
            self.write_map(&map, &always_current)?;
        }
        Ok(())
    }

    /// `hasKey`: presence of a non-empty string entry (no decryption).
    pub fn has_key(&self, provider_id: &str) -> bool {
        self.idle();
        match self.read_map() {
            Ok(map) => secret_key_entry(&map, provider_id).is_some_and(|v| !v.is_empty()),
            Err(e) => {
                (self.log)("Could not read the encrypted provider key store.", &e);
                false
            }
        }
    }

    /// `deleteKey`: the active key and its binding; quarantines are kept.
    pub fn delete_key(&self, provider_id: &str) -> Result<(), SecretsError> {
        self.delete_key_guarded(provider_id, &always_current)
    }

    /// `deleteKey` with a mutation guard.
    pub fn delete_key_guarded(&self, provider_id: &str, is_current: &dyn Fn() -> bool) -> Result<(), SecretsError> {
        let _serial = self.serial();
        assert_mutation_current(is_current)?;
        let mut map = self.read_map()?;
        assert_mutation_current(is_current)?;
        let removed_key = delete_secret_key_entry(&mut map, provider_id);
        let removed_binding = delete_secret_key_entry(&mut map, &format!("{PROVIDER_BINDING_PREFIX}{provider_id}"));
        if removed_key || removed_binding {
            self.write_map(&map, is_current)?;
        }
        Ok(())
    }

    /// `deleteProviderKeyWithQuarantine`: explicit removal drops the active pair and both
    /// recovery quarantines in one write.
    pub fn delete_provider_key_with_quarantine(&self, provider_id: &str) -> Result<(), SecretsError> {
        let _serial = self.serial();
        let mut map = self.read_map()?;
        let ids = [
            provider_id.to_owned(),
            format!("{PROVIDER_BINDING_PREFIX}{provider_id}"),
            format!("{PROVIDER_QUARANTINE_KEY_PREFIX}{provider_id}"),
            format!("{PROVIDER_QUARANTINE_BINDING_PREFIX}{provider_id}"),
            format!("{PROVIDER_LEGACY_QUARANTINE_KEY_PREFIX}{provider_id}"),
            format!("{PROVIDER_LEGACY_QUARANTINE_BINDING_PREFIX}{provider_id}"),
        ];
        let removed: Vec<bool> = ids.iter().map(|id| delete_secret_key_entry(&mut map, id)).collect();
        if removed.into_iter().any(|r| r) {
            self.write_map(&map, &always_current)?;
        }
        Ok(())
    }

    /// `deleteKeyFamily`: one namespaced credential and every colon-delimited child.
    pub fn delete_key_family(&self, provider_id: &str) -> Result<(), SecretsError> {
        let _serial = self.serial();
        let mut map = self.read_map()?;
        if delete_secret_key_family(&mut map, provider_id, PROVIDER_BINDING_PREFIX)? {
            self.write_map(&map, &always_current)?;
        }
        Ok(())
    }

    /// `clearAll`.
    pub fn clear_all(&self) -> Result<(), SecretsError> {
        let _serial = self.serial();
        self.write_map(&SecretKeyMap::new(), &always_current)
    }

    /// `migrateKeys`: run `migrate` over the map and write when it reports a change.
    pub fn migrate_keys(&self, migrate: impl FnOnce(&mut SecretKeyMap) -> bool) -> Result<(), SecretsError> {
        let _serial = self.serial();
        let mut map = self.read_map()?;
        if migrate(&mut map) {
            self.write_map(&map, &always_current)?;
        }
        Ok(())
    }
}
