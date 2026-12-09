//! `createConfigStore` (`config-store-core.ts`): the read/write API the rest of the app calls
//! for providers, settings, MCP servers, skills and workspaces, over the portable intent /
//! machine-local split. Seeding runs the split, the Pi provider identity migration (with its
//! cache, preference and key re-homing), the workspace default, and the Web Search and
//! approval-mode seeds once; a deferred migration keeps every write refused with the TS message.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_config::portable::{merge_provider_model_cache_entries, normalize_portable_config, provider_route};
use aiden_config::provider_migration::{
    LegacyGooglePresetCatalog, ProviderConfigMigrationShape, migrate_pi_provider_config,
    needs_legacy_google_preset_catalog,
};
use aiden_config::{Migration, PortableConfigStores, normalize::normalize_provider_model_cache_shape};
use aiden_fs::StoreError;
use aiden_json::{Object, Value};
use aiden_providers::portable_provider::{compose_stored_provider, split_stored_provider};
pub use aiden_secrets::provider_keys::KeyMigration;

use crate::runtime_settings::runtime_settings_from;
use aiden_secrets::secret_map::{PROVIDER_LEGACY_QUARANTINE_BINDING_PREFIX, PROVIDER_LEGACY_QUARANTINE_KEY_PREFIX};

/// The slice of the keychain store this module needs (`SecretsPort` in `config-store-core.ts`).
pub trait SecretsPort: Send + Sync {
    /// `hasKey(providerId)`.
    fn has_key(&self, provider_id: &str) -> bool;
    /// `getProviderKey(providerId, binding)`; `None` when absent or unbound.
    fn get_provider_key(&self, provider_id: &str, binding: &str) -> Option<String>;
    /// Explicit removal: also drops the provider's recovery quarantines.
    fn delete_provider_key_with_quarantine(&self, provider_id: &str);
    /// `migrateKeys(migrate)`: run `migrate` over the raw key records and publish them when it
    /// reports a change. An error is a keychain failure; the migration retries on a later read.
    ///
    /// # Errors
    /// The keychain could not be read or written.
    fn migrate_keys(&self, migrate: &mut dyn FnMut(&mut Object) -> bool) -> Result<(), String>;
    /// `migrateProviderKeysWithBindings`: move and bind every alias's key in one publication;
    /// `false` when any record is ambiguous (nothing moves).
    ///
    /// # Errors
    /// The keychain could not be read or written.
    fn migrate_provider_keys_with_bindings(&self, migrations: &[KeyMigration]) -> Result<bool, String>;
}

/// The real keychain store (`secrets.ts`).
impl SecretsPort for aiden_secrets::provider_keys::ProviderKeyStore {
    fn has_key(&self, provider_id: &str) -> bool {
        aiden_secrets::provider_keys::ProviderKeyStore::has_key(self, provider_id)
    }
    fn get_provider_key(&self, provider_id: &str, binding: &str) -> Option<String> {
        aiden_secrets::provider_keys::ProviderKeyStore::get_provider_key(self, provider_id, binding)
            .map(|key| key.as_str().to_owned())
    }
    fn delete_provider_key_with_quarantine(&self, provider_id: &str) {
        // A failed delete leaves the key unbound to any provider record; the next save rebinds.
        drop(aiden_secrets::provider_keys::ProviderKeyStore::delete_provider_key_with_quarantine(self, provider_id));
    }
    fn migrate_keys(&self, migrate: &mut dyn FnMut(&mut Object) -> bool) -> Result<(), String> {
        aiden_secrets::provider_keys::ProviderKeyStore::migrate_keys(self, |map| migrate(map))
            .map_err(|error| error.to_string())
    }
    fn migrate_provider_keys_with_bindings(&self, migrations: &[KeyMigration]) -> Result<bool, String> {
        aiden_secrets::provider_keys::ProviderKeyStore::migrate_provider_keys_with_bindings(self, migrations)
            .map_err(|error| error.to_string())
    }
}

/// A keychain with nothing in it (settings-only callers and tests that never touch keys).
#[derive(Debug, Default)]
pub struct NoSecrets;

impl SecretsPort for NoSecrets {
    fn has_key(&self, _provider_id: &str) -> bool {
        false
    }
    fn get_provider_key(&self, _provider_id: &str, _binding: &str) -> Option<String> {
        None
    }
    fn delete_provider_key_with_quarantine(&self, _provider_id: &str) {}
    fn migrate_keys(&self, _migrate: &mut dyn FnMut(&mut Object) -> bool) -> Result<(), String> {
        Ok(())
    }
    fn migrate_provider_keys_with_bindings(&self, _migrations: &[KeyMigration]) -> Result<bool, String> {
        Ok(true)
    }
}

/// `reportDeferredError(area, error)`.
pub type DeferredErrorReporter = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Why a config-store write was refused.
#[derive(Debug, thiserror::Error)]
pub enum ConfigStoreError {
    /// The profile needs a migration this build does not run.
    #[error("Config migration is deferred; fix ~/.aiden/config.json and restart before changing settings.")]
    Deferred,
    /// The portable document holds malformed data this build refuses to rewrite.
    #[error("{0}")]
    Message(String),
    /// The store refused or failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

type WorkspaceListener = (usize, Arc<dyn Fn() + Send + Sync>);

#[derive(Default)]
struct SecretMigrationState {
    aliases: Vec<(String, String)>,
    targets: Vec<(String, String)>,
    complete: bool,
    // Unresolved (not failed) records wait for the next launch; a keychain error still
    // retries on the next read.
    deferred: bool,
}

/// `createConfigStore`.
pub struct ConfigStore {
    stores: Arc<PortableConfigStores>,
    secrets: Arc<dyn SecretsPort>,
    report_deferred_error: DeferredErrorReporter,
    // Held for the whole seed, so concurrent first reads run it once (`seedPromise`).
    seeded: Mutex<bool>,
    secret_migration: Mutex<SecretMigrationState>,
    retired_mcp_ids: Mutex<Vec<String>>,
    workspace_listeners: Mutex<Vec<WorkspaceListener>>,
    next_listener: std::sync::atomic::AtomicUsize,
    compaction_snapshot: Mutex<Option<(Value, Arc<CompactionSettingsSnapshot>)>>,
}

/// `CompactionSettingsSnapshot`: parsed compaction preferences; invalid stored overrides read
/// as absent, as in `getSettings`.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactionSettingsSnapshot {
    /// `compactionEngine`.
    pub compaction_engine: aiden_generation_core::compaction::CompactionEngine,
    /// `compactionModelOverrides`.
    pub compaction_model_overrides: Option<Value>,
}

/// `migrateLegacyPiProviderId` (the shared mapping in `aiden_shared::google_provider`).
pub fn migrate_legacy_pi_provider_id(provider_id: Option<&str>) -> Option<String> {
    aiden_shared::google_provider::migrate_legacy_pi_provider_id(provider_id).map(str::to_owned)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn own_object<'a>(record: &'a Object, key: &str) -> Option<&'a Object> {
    record.get(key).and_then(Value::as_object)
}

fn has_provider_cache(entry: Option<&Object>) -> bool {
    entry.is_some_and(|entry| entry.contains_key("models") || entry.contains_key("modelMetadata"))
}

/// The draft's `settings` object, created when absent.
fn settings_object_mut(document: &mut Value) -> Result<&mut Object, StoreError> {
    let Some(root) = document.as_object_mut() else {
        return Err(StoreError::other("Invalid settings document."));
    };
    if !root.get("settings").is_some_and(Value::is_object) {
        root.insert("settings", Value::Object(Object::new()));
    }
    root.get_mut("settings")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| StoreError::other("Invalid settings document."))
}

fn set_or_remove(record: &mut Object, key: &str, value: Option<Value>) {
    match value {
        Some(value) => {
            record.insert(key, value);
        }
        None => {
            record.remove(key);
        }
    }
}

fn json_eq(left: &Value, right: &Value) -> bool {
    aiden_json::to_string(left) == aiden_json::to_string(right)
}

fn strings_value(list: Option<Vec<String>>) -> Option<Value> {
    list.map(|list| Value::Array(list.into_iter().map(|s| Value::from(s.as_str())).collect()))
}

impl ConfigStore {
    /// `createConfigStore(stores, secrets)`.
    pub fn new(stores: PortableConfigStores, secrets: Arc<dyn SecretsPort>) -> Self {
        Self::new_shared(Arc::new(stores), secrets)
    }

    /// `createConfigStore` over stores another service already owns.
    pub fn new_shared(stores: Arc<PortableConfigStores>, secrets: Arc<dyn SecretsPort>) -> Self {
        Self {
            stores,
            secrets,
            report_deferred_error: Arc::new(|_, _| {}),
            seeded: Mutex::new(false),
            secret_migration: Mutex::new(SecretMigrationState::default()),
            retired_mcp_ids: Mutex::new(Vec::new()),
            workspace_listeners: Mutex::new(Vec::new()),
            next_listener: std::sync::atomic::AtomicUsize::new(1),
            compaction_snapshot: Mutex::new(None),
        }
    }

    /// `createConfigStore(stores, secrets, reportDeferredError)`.
    #[must_use]
    pub fn with_deferred_error_reporter(mut self, report: DeferredErrorReporter) -> Self {
        self.report_deferred_error = report;
        self
    }

    /// The stores this config store reads and writes (the TS bundle exposes them to tests).
    pub fn stores(&self) -> &PortableConfigStores {
        &self.stores
    }

    /// The shared stores handle (so another service can reuse the same config store).
    pub fn shared_stores(&self) -> Arc<PortableConfigStores> {
        Arc::clone(&self.stores)
    }

    /// `ensureSeeded`: migrate onto the split layout, run the provider identity migration,
    /// then backfill anything a newer release added. `false` while the migration is deferred
    /// (reads keep working; writes are refused). Startup calls this before any reader.
    pub fn ensure_seeded(&self) -> bool {
        self.try_ensure_seeded().unwrap_or(false)
    }

    /// [`Self::ensure_seeded`], surfacing a store error the way the TS seed promise rejects.
    ///
    /// # Errors
    /// A store read or write failed while seeding; the next call retries.
    pub fn try_ensure_seeded(&self) -> Result<bool, ConfigStoreError> {
        {
            let mut seeded = lock(&self.seeded);
            if !*seeded {
                if !self.seed()? {
                    return Ok(false);
                }
                *seeded = true;
            }
        }
        // Provider credentials are independently encrypted, so malformed or temporarily
        // unavailable secret storage defers only key migration, never startup or reads.
        self.attempt_secret_migration();
        Ok(true)
    }

    fn require_seeded_for_write(&self) -> Result<(), ConfigStoreError> {
        if self.try_ensure_seeded()? { Ok(()) } else { Err(ConfigStoreError::Deferred) }
    }

    #[allow(clippy::too_many_lines, reason = "one TS seed body, kept in its order")]
    fn seed(&self) -> Result<bool, ConfigStoreError> {
        if self.stores.ensure_migrated() != Migration::Complete {
            return Ok(false);
        }
        if self.stores.local.loaded_from_unsafe_file()? || self.stores.portable.loaded_from_corrupt_file()? {
            return Ok(false);
        }
        let seeded = self.stores.local.load()?.get("seeded") == Some(&Value::Bool(true));
        let cache_before =
            own_object(self.stores.model_cache.load()?.as_object().unwrap_or(&Object::new()), "byProvider")
                .cloned()
                .unwrap_or_default();
        let current = runtime_settings_from(&self.raw_settings()?);
        // Read-modify-*maybe*-write: the portable file is hand-edited, so it is rewritten only
        // on a real change.
        let before = self.stores.portable.load()?;
        self.note_retired_mcp_servers(&before);
        let normalized = normalize_portable_config(&before);
        if normalized.unsafe_ {
            return Ok(false);
        }
        let mut config = normalized.config;
        let aliases_before = own_object(&config, "providerIdAliases").cloned().unwrap_or_default();
        // A fresh install already starts with no providers; never use this machine's seed
        // marker to clear portable provider intent copied here from another machine.
        let providers: Vec<Value> = config
            .get("providers")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_object)
                    .map(|intent| {
                        let id = intent.get("id").and_then(Value::as_str).unwrap_or_default();
                        Value::Object(compose_stored_provider(intent, own_object(&cache_before, id)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut draft = ProviderConfigMigrationShape {
            providers,
            last_provider_id: current.get("lastProviderId").and_then(Value::as_str).map(str::to_owned),
            provider_id_aliases: Some(aliases_before.clone()),
        };
        let google = needs_legacy_google_preset_catalog(&draft.providers).then(LegacyGooglePresetCatalog::bundled);
        let providers_changed = migrate_pi_provider_config(&mut draft, google.as_ref());
        let intents: Vec<Value> = draft
            .providers
            .iter()
            .filter_map(Value::as_object)
            .map(|provider| Value::Object(split_stored_provider(provider).intent))
            .collect();
        config.insert("providers", Value::Array(intents));
        let migrated_aliases = draft.provider_id_aliases.clone().unwrap_or_default();
        config.insert("providerIdAliases", Value::Object(migrated_aliases.clone()));
        let mut alias_routes_for_migration = aliases_before;
        for (source, target) in &migrated_aliases {
            if !alias_routes_for_migration.contains_key(source) {
                alias_routes_for_migration.insert(source.clone(), target.clone());
            }
        }
        let last_provider_id = draft.last_provider_id.clone();
        let migrated = draft.providers;
        if normalize_portable_config(&Value::Object(config.clone())).unsafe_ {
            // Migration may add an alias to an otherwise maximum-capacity graph. Never publish
            // a document this same build would reject on restart.
            return Ok(false);
        }

        let active: HashSet<String> = config
            .get("providers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| p.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let mut routes = aiden_config::guards::resolved_provider_alias_routes(&alias_routes_for_migration);
        routes.sort_by_key(|(_, _, depth)| *depth);
        let cache_alias_entries: Vec<(String, String)> = routes
            .into_iter()
            .map(|(source, target, _)| (source, target))
            .filter(|(legacy, target)| legacy != target && !active.contains(legacy) && active.contains(target))
            .collect();
        // Identity changes apply to provider/model keyed preferences too. Custom aliases keep
        // precedence over the built-in Azure rename.
        let mut preference_routes = cache_alias_entries.clone();
        if !preference_routes.iter().any(|(legacy, _)| legacy == "azure-openai-responses") {
            preference_routes.push(("azure-openai-responses".to_owned(), "azure".to_owned()));
        }
        // The Agent Slider shares this file with the providers, so its stops move in the same
        // write that renames them; a malformed or newer hand edit stays as written.
        if let Some(mut slider) = config.get("agentSlider").cloned() {
            for (legacy, target) in &preference_routes {
                if let Some(next) =
                    aiden_composer_core::agent_slider::remap_agent_slider_provider(&slider, legacy, target)
                {
                    slider = next;
                }
            }
            config.insert("agentSlider", slider);
        }
        if !json_eq(&Value::Object(config.clone()), &before) {
            self.stores.portable.save(Value::Object(config.clone()), &|| true)?;
        }
        if !seeded {
            self.stores.local.update(
                |local| {
                    if let Some(root) = local.as_object_mut() {
                        root.insert("seeded", Value::Bool(true));
                    }
                    Ok(())
                },
                &|| true,
                None,
            )?;
        }

        let mut hidden = current.get("hiddenModelsByProvider").cloned();
        let mut pinned = aiden_provider_prefs::model_preferences::normalize_pinned_models(current.get("pinnedModels"));
        let mut recent = aiden_provider_prefs::model_preferences::normalize_recent_models(current.get("recentModels"));
        let current_thinking = current.get("providerThinkingByModel").cloned().unwrap_or(Value::Object(Object::new()));
        let current_overrides =
            current.get("compactionModelOverrides").cloned().unwrap_or(Value::Object(Object::new()));
        let mut thinking = current_thinking.as_object().cloned().unwrap_or_default();
        let mut overrides = current_overrides.as_object().cloned().unwrap_or_default();
        for (legacy, target) in &preference_routes {
            hidden = aiden_shared::model_visibility::remap_hidden_model_provider(hidden.as_ref(), legacy, target)
                .map(Value::Object);
            pinned = aiden_provider_prefs::model_preferences::remap_pinned_models_provider(
                pinned.as_deref(),
                legacy,
                target,
            );
            recent = aiden_provider_prefs::model_preferences::remap_recent_models_provider(
                recent.as_deref(),
                legacy,
                target,
            );
            if let Some(legacy_entry) = thinking.get(legacy).cloned() {
                let mut merged = legacy_entry.as_object().cloned().unwrap_or_default();
                if let Some(existing) = own_object(&thinking, target) {
                    for (key, value) in existing {
                        merged.insert(key.clone(), value.clone());
                    }
                }
                thinking.insert(target.as_str(), Value::Object(merged));
                thinking.remove(legacy);
            }
            let prefix = format!("{legacy}/");
            let keys: Vec<String> = overrides.keys().filter(|key| key.starts_with(&prefix)).cloned().collect();
            for key in keys {
                let moved = format!("{target}/{}", &key[prefix.len()..]);
                if !overrides.contains_key(&moved)
                    && let Some(value) = overrides.get(&key).cloned()
                {
                    overrides.insert(moved, value);
                }
                overrides.remove(&key);
            }
        }
        let pinned_value = strings_value(pinned);
        let recent_value = strings_value(recent);
        let current_last = current.get("lastProviderId").and_then(Value::as_str).map(str::to_owned);
        if !json_eq(&Value::Object(thinking.clone()), &current_thinking)
            || !json_eq(&Value::Object(overrides.clone()), &current_overrides)
            || last_provider_id != current_last
            || hidden.as_ref() != current.get("hiddenModelsByProvider")
            || pinned_value.as_ref() != current.get("pinnedModels")
            || recent_value.as_ref() != current.get("recentModels")
        {
            self.stores.settings.update(
                |document| {
                    let settings = settings_object_mut(document)?;
                    match &last_provider_id {
                        Some(id) => settings.insert("lastProviderId", Value::from(id.as_str())),
                        None => settings.remove("lastProviderId"),
                    };
                    match &hidden {
                        Some(hidden) => settings.insert("hiddenModelsByProvider", hidden.clone()),
                        None => settings.remove("hiddenModelsByProvider"),
                    };
                    if let Some(pinned) = &pinned_value {
                        settings.insert("pinnedModels", pinned.clone());
                    }
                    if let Some(recent) = &recent_value {
                        settings.insert("recentModels", recent.clone());
                    }
                    if !thinking.is_empty() {
                        settings.insert("providerThinkingByModel", Value::Object(thinking.clone()));
                    }
                    if !overrides.is_empty() {
                        settings.insert("compactionModelOverrides", Value::Object(overrides.clone()));
                    }
                    Ok(())
                },
                &|| true,
                None,
            )?;
        }
        let mut targets: Vec<(String, String)> = Vec::new();
        for (_, target) in &cache_alias_entries {
            let Some(intent) = config
                .get("providers")
                .and_then(Value::as_array)
                .and_then(|list| list.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(target.as_str())))
                .and_then(Value::as_object)
            else {
                continue;
            };
            let stored = compose_stored_provider(intent, own_object(&cache_before, target));
            let binding = aiden_json::to_string(&Value::Object(connection_snapshot(&Value::Object(stored))));
            match targets.iter_mut().find(|(id, _)| id == target) {
                Some(entry) => entry.1 = binding,
                None => targets.push((target.clone(), binding)),
            }
        }
        {
            let mut secrets = lock(&self.secret_migration);
            secrets.aliases = cache_alias_entries.clone();
            secrets.targets = targets;
        }
        let repair_needed =
            cache_alias_entries.iter().any(|(legacy, _)| has_provider_cache(own_object(&cache_before, legacy)));
        if providers_changed || repair_needed {
            // Re-home the discovery cache onto the IDs that survived; entries for retired
            // presets are dropped. Alias repair also runs on later launches so a crash after the
            // portable write cannot strand cache data.
            self.stores.model_cache.update(
                |draft| {
                    let Some(root) = draft.as_object_mut() else {
                        return Err(StoreError::other("Invalid provider model cache."));
                    };
                    if providers_changed {
                        let mut next = Object::new();
                        for provider in migrated.iter().filter_map(Value::as_object) {
                            let id = provider.get("id").and_then(Value::as_str).unwrap_or_default();
                            let embedded = split_stored_provider(provider).cache;
                            let existing = own_object(&cache_before, id);
                            let mut legacy = Object::new();
                            for (legacy_id, _) in cache_alias_entries.iter().filter(|(_, target)| target == id) {
                                legacy = merge_provider_model_cache_entries(
                                    own_object(&cache_before, legacy_id),
                                    Some(&legacy),
                                );
                            }
                            let cache = merge_provider_model_cache_entries(
                                Some(&merge_provider_model_cache_entries(Some(&embedded), Some(&legacy))),
                                existing,
                            );
                            if has_provider_cache(Some(&cache)) {
                                next.insert(id, Value::Object(cache));
                            }
                        }
                        root.insert("byProvider", Value::Object(next));
                        return Ok(());
                    }
                    let mut by_provider = own_object(root, "byProvider").cloned().unwrap_or_default();
                    for (legacy_id, target) in &cache_alias_entries {
                        let legacy = own_object(&by_provider, legacy_id).cloned();
                        if !has_provider_cache(legacy.as_ref()) {
                            continue;
                        }
                        let merged =
                            merge_provider_model_cache_entries(legacy.as_ref(), own_object(&by_provider, target));
                        by_provider.insert(target.as_str(), Value::Object(merged));
                        by_provider.remove(legacy_id);
                    }
                    root.insert("byProvider", Value::Object(by_provider));
                    Ok(())
                },
                &|| true,
                None,
            )?;
        }
        self.stores.local.update(
            |local| {
                let Some(root) = local.as_object_mut() else {
                    return Err(StoreError::other("Invalid local config document."));
                };
                if !root.get("workspaces").is_some_and(|w| w.as_array().is_some_and(|a| !a.is_empty())) {
                    root.insert(
                        "workspaces",
                        Value::Array(vec![aiden_config::default_workspace(self.stores.now_ms())]),
                    );
                }
                Ok(())
            },
            &|| true,
            None,
        )?;
        self.ensure_web_search_settings()?;
        self.ensure_approval_mode_settings()?;
        Ok(true)
    }

    fn attempt_secret_migration(&self) {
        let mut state = lock(&self.secret_migration);
        if state.complete || state.deferred {
            return;
        }
        let mut unresolved = false;
        let custom_sources: HashSet<&str> = state.aliases.iter().map(|(legacy, _)| legacy.as_str()).collect();
        let binding_by_target: HashMap<&str, &str> =
            state.targets.iter().map(|(id, binding)| (id.as_str(), binding.as_str())).collect();
        let migrations: Vec<KeyMigration> = state
            .aliases
            .iter()
            .filter_map(|(legacy, target)| {
                binding_by_target.get(target.as_str()).map(|binding| KeyMigration {
                    legacy_provider_id: legacy.clone(),
                    provider_id: target.clone(),
                    binding: (*binding).to_owned(),
                })
            })
            .collect();
        let outcome = (|| -> Result<(), String> {
            if migrations.len() != state.aliases.len()
                || !self.secrets.migrate_provider_keys_with_bindings(&migrations)?
            {
                unresolved = true;
            }
            self.secrets.migrate_keys(&mut |keys| {
                let google = aiden_shared::google_provider::GOOGLE_PROVIDER_ID;
                let Some(legacy) = keys.get("gemini").cloned() else { return false };
                if custom_sources.contains("gemini") {
                    return false;
                }
                if legacy.as_str().is_none() {
                    unresolved = true;
                    return false;
                }
                let quarantine_key = format!("{PROVIDER_LEGACY_QUARANTINE_KEY_PREFIX}gemini");
                let quarantine_binding = format!("{PROVIDER_LEGACY_QUARANTINE_BINDING_PREFIX}gemini");
                match keys.get(google) {
                    None => {
                        keys.insert(google, legacy);
                    }
                    // The current google key wins; the superseded one stays recoverable but
                    // can no longer reach any provider.
                    Some(Value::String(_))
                        if !keys.contains_key(&quarantine_key) && !keys.contains_key(&quarantine_binding) =>
                    {
                        keys.insert(quarantine_key, legacy);
                    }
                    Some(_) => {
                        unresolved = true;
                        return false;
                    }
                }
                keys.remove("gemini");
                true
            })
        })();
        match outcome {
            Err(error) => (self.report_deferred_error)("provider-secret-migration", &error),
            Ok(()) if unresolved => {
                // The same records give the same outcome, so later reads in this process
                // neither re-run the keychain migration nor re-report it.
                state.deferred = true;
                (self.report_deferred_error)(
                    "provider-secret-migration",
                    "Legacy provider credentials contain unresolved future-version records.",
                );
            }
            Ok(()) => state.complete = true,
        }
    }

    /// The raw stored `settings` object (normalized by the store's load).
    fn raw_settings(&self) -> Result<Object, ConfigStoreError> {
        let document = self.stores.settings.load()?;
        Ok(own_object(document.as_object().unwrap_or(&Object::new()), "settings").cloned().unwrap_or_default())
    }

    /// `ensureWebSearchSettings`: materialize the v2 Web Search preference exactly once during
    /// seeding. Local JSON and keychain only; no provider adapter is reachable from here.
    fn ensure_web_search_settings(&self) -> Result<(), ConfigStoreError> {
        let document = self.stores.settings.load()?;
        if self.stores.settings.loaded_from_corrupt_file()? {
            return Ok(());
        }
        let settings = document.get("settings").and_then(Value::as_object).cloned().unwrap_or_default();
        if settings.contains_key("webSearch") {
            return Ok(());
        }
        let local = self.stores.local.load()?;
        let profile_kind =
            local.get("webSearchProfileKind").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| {
                if local.get("aidenDirMigratedAt").and_then(Value::as_f64).is_some() {
                    "upgrade".to_owned()
                } else if local.get("seeded") == Some(&Value::Bool(false)) {
                    "fresh".to_owned()
                } else {
                    "upgrade".to_owned()
                }
            });
        let mut evidence = Object::new();
        evidence.insert("profileKind", Value::from(profile_kind.as_str()));
        evidence.insert("seeded", local.get("seeded").cloned().unwrap_or(Value::Null));
        evidence.insert("hasPersistedProfile", Value::Bool(profile_kind == "upgrade"));
        evidence.insert(
            "settingsFileExists",
            Value::Bool(self.stores.settings.loaded_disk_contents().is_ok_and(|bytes| bytes.is_some())),
        );
        evidence.insert("onboarding", settings.get("onboarding").cloned().unwrap_or(Value::Null));
        let mut input = Object::new();
        input.insert("exaEnabled", settings.get("exaEnabled").cloned().unwrap_or(Value::Null));
        input.insert("hasExaKey", Value::Bool(self.secrets.has_key("exa")));
        input.insert("evidence", Value::Object(evidence));
        let report = aiden_web::search::registry::migrate_web_search_settings_with_report(&Value::Object(input))
            .map_err(ConfigStoreError::Message)?;
        self.stores.settings.update(
            |document| {
                if let Some(settings) =
                    document.as_object_mut().and_then(|root| root.get_mut("settings")).and_then(Value::as_object_mut)
                {
                    settings.insert("webSearch", report.settings.to_value());
                }
                Ok(())
            },
            &|| true,
            None,
        )?;
        Ok(())
    }

    /// `ensureApprovalModeSettings`: an install already in use gets Ask, never Auto; a fresh one
    /// stays unset and follows a usable model to Auto. The seed records the decision once.
    fn ensure_approval_mode_settings(&self) -> Result<(), ConfigStoreError> {
        let document = self.stores.settings.load()?;
        if self.stores.settings.loaded_from_corrupt_file()? {
            return Ok(());
        }
        let settings = document.get("settings").and_then(Value::as_object).cloned().unwrap_or_default();
        if matches!(settings.get("approvalModeOrigin").and_then(Value::as_str), Some("fresh" | "upgrade")) {
            return Ok(());
        }
        let local = self.stores.local.load()?;
        let onboarding_outcome = settings
            .get("onboarding")
            .and_then(Value::as_object)
            .and_then(|onboarding| onboarding.get("outcome"))
            .and_then(Value::as_str);
        let workspaces = local.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default();
        let in_use = onboarding_outcome.is_some_and(|outcome| outcome != "incomplete")
            || settings.get("lastProviderId").and_then(Value::as_str).is_some()
            || workspaces.iter().any(|workspace| {
                workspace.get("id").and_then(Value::as_str) != Some("default")
                    || workspace.get("folderPath").and_then(Value::as_str).is_some()
            });
        let mode = aiden_approvals::approval_mode::approval_mode_after_upgrade(
            aiden_approvals::approval_mode::ApprovalModeMigrationEvidence {
                stored: aiden_approvals::approval_mode::parse_approval_mode(settings.get("approvalMode")).is_some(),
                upgraded_profile: local.get("webSearchProfileKind").and_then(Value::as_str) == Some("upgrade")
                    || (local.get("webSearchProfileKind").is_none()
                        && local.get("seeded") != Some(&Value::Bool(false))),
                in_use,
            },
        );
        self.stores.settings.update(
            |document| {
                if let Some(settings) =
                    document.as_object_mut().and_then(|root| root.get_mut("settings")).and_then(Value::as_object_mut)
                {
                    if settings.contains_key("approvalModeOrigin") {
                        return Ok(());
                    }
                    match mode {
                        Some(mode) => {
                            settings.insert("approvalMode", Value::from(mode.as_str()));
                            settings.insert("approvalModeOrigin", Value::from("upgrade"));
                        }
                        None => {
                            settings.insert("approvalModeOrigin", Value::from("fresh"));
                        }
                    }
                }
                Ok(())
            },
            &|| true,
            None,
        )?;
        Ok(())
    }

    /// `providerLegacyCredentialMigrationReady`: no legacy key may be attributed until both the
    /// portable document and the encrypted keys are safe.
    pub fn provider_legacy_credential_migration_ready(&self) -> bool {
        self.try_provider_legacy_credential_migration_ready().unwrap_or(false)
    }

    /// [`Self::provider_legacy_credential_migration_ready`], surfacing a storage error (a
    /// portable root that is not a private regular file) the way the TS promise rejects.
    ///
    /// # Errors
    /// The portable or local store could not be read.
    pub fn try_provider_legacy_credential_migration_ready(&self) -> Result<bool, ConfigStoreError> {
        if !self.try_ensure_seeded()? || !lock(&self.secret_migration).complete {
            return Ok(false);
        }
        if self.stores.portable.loaded_from_corrupt_file()? {
            return Ok(false);
        }
        Ok(!normalize_portable_config(&self.stores.portable.load()?).unsafe_)
    }

    /// `legacyProviderKeyOwnedByBuiltin`: an alias that redirects the legacy id belongs to a
    /// custom endpoint, so a built-in logout must leave its key alone.
    pub fn legacy_provider_key_owned_by_builtin(&self, legacy_id: &str) -> bool {
        if !self.provider_legacy_credential_migration_ready() {
            return false;
        }
        let Ok(document) = self.read_portable() else { return false };
        let target = document.get("providerIdAliases").and_then(Value::as_object).and_then(|m| m.get(legacy_id));
        match target.and_then(Value::as_str) {
            None => true,
            Some(target) => target == legacy_id,
        }
    }

    fn read_portable(&self) -> Result<Object, ConfigStoreError> {
        // Reads stay available after a deferred seed (TS `readPortable` loads regardless); only
        // writes require the completed migration.
        self.try_ensure_seeded()?;
        let loaded = self.stores.portable.load()?;
        self.note_retired_mcp_servers(&loaded);
        Ok(normalize_portable_config(&loaded).config)
    }

    /// `onWorkspacesChanged`: observe committed workspace saves and removals (the Remote host
    /// feed), and global approval-mode changes that alter every workspace's access tier.
    pub fn on_workspaces_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> usize {
        let id = self.next_listener.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.workspace_listeners.lock().unwrap_or_else(PoisonError::into_inner).push((id, listener));
        id
    }

    /// Stop observing workspace changes.
    pub fn off_workspaces_changed(&self, id: usize) {
        self.workspace_listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(listener_id, _)| *listener_id != id);
    }

    fn notify_workspace_listeners(&self) {
        let listeners: Vec<Arc<dyn Fn() + Send + Sync>> = self
            .workspace_listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(_, listener)| Arc::clone(listener))
            .collect();
        for listener in listeners {
            listener();
        }
    }

    fn note_retired_mcp_servers(&self, document: &Value) {
        let Some(servers) = document.get("mcpServers") else { return };
        let mut tracked = self.retired_mcp_ids.lock().unwrap_or_else(PoisonError::into_inner);
        for id in aiden_config::retired_mcp_server_ids(servers) {
            if !tracked.contains(&id) {
                tracked.push(id);
            }
        }
    }

    /// `retiredMcpServerIds`: saved legacy SSE servers dropped on load, whose credentials still
    /// need cleanup.
    pub fn retired_mcp_server_ids(&self) -> Result<Vec<String>, ConfigStoreError> {
        self.read_portable()?;
        Ok(self.retired_mcp_ids.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }

    /// `forgetRetiredMcpServerIds`.
    pub fn forget_retired_mcp_server_ids(&self, ids: &[String]) {
        let mut tracked = self.retired_mcp_ids.lock().unwrap_or_else(PoisonError::into_inner);
        tracked.retain(|id| !ids.contains(id));
    }

    /// `portableConfigSafeForCredentialReconciliation(reloadFromDisk)`: a restart journal must
    /// decide from authoritative disk bytes, never cache.
    pub fn portable_config_safe_for_credential_reconciliation(
        &self,
        reload_from_disk: bool,
    ) -> Result<bool, ConfigStoreError> {
        if !self.ensure_seeded() {
            return Ok(false);
        }
        if reload_from_disk {
            // A prior config mutation may have failed after publication.
            let _ = self.stores.portable.reload()?;
        }
        if self.stores.portable.loaded_from_corrupt_file()? {
            return Ok(false);
        }
        Ok(!normalize_portable_config(&self.stores.portable.load()?).unsafe_)
    }

    /// `portableConfigSafeForCredentialReconciliation()`.
    pub fn portable_config_safe(&self) -> Result<bool, ConfigStoreError> {
        self.portable_config_safe_for_credential_reconciliation(true)
    }

    /// `cachedPortableConfigSafeForCredentialReconciliation()`: never consumes a reload signal.
    pub fn cached_portable_config_safe(&self) -> Result<bool, ConfigStoreError> {
        self.portable_config_safe_for_credential_reconciliation(false)
    }

    fn read_settings(&self) -> Result<Object, ConfigStoreError> {
        self.try_ensure_seeded()?;
        let document = self.stores.settings.load()?;
        Ok(document.get("settings").and_then(Value::as_object).cloned().unwrap_or_default())
    }

    /// `getSettings`: the stored settings object (settings.json's `settings`) with the defaults
    /// the runtime projection supplies.
    pub fn get_settings(&self) -> Result<Object, ConfigStoreError> {
        let settings = self.read_settings()?;
        Ok(self.public_settings(&settings))
    }

    /// `publicSettings`: the runtime projection plus the Agent Slider read from the portable
    /// config, its only durable home. A malformed hand-edited slider reads as absent and says
    /// so, so the editor can tell it from "never set up".
    fn public_settings(&self, settings: &Object) -> Object {
        let mut runtime = runtime_settings_from(settings);
        let Ok(document) = self.try_ensure_seeded().and_then(|_| Ok(self.stores.portable.load()?)) else {
            // An unreadable portable root leaves machine-local settings readable.
            return runtime;
        };
        if let Some(raw) = document.get("agentSlider") {
            match aiden_composer_core::agent_slider::normalize_agent_slider(raw) {
                Some(slider) => {
                    runtime.insert("agentSlider", slider.to_value());
                }
                None => {
                    runtime.insert("agentSliderUnreadable", Value::Bool(true));
                }
            }
        }
        runtime
    }

    /// `updateSettings`: a settings-lease mutation that returns the public settings.
    fn update_settings(
        &self,
        mutate: impl FnOnce(&mut Object) -> Result<(), StoreError>,
    ) -> Result<Object, ConfigStoreError> {
        let saved = self.mutate_settings_object(mutate)?;
        Ok(self.public_settings(&saved))
    }

    fn resolved_slider(&self, value: &Value) -> Result<Value, ConfigStoreError> {
        let slider = aiden_composer_core::agent_slider::parse_agent_slider_patch(value)
            .map_err(|error| ConfigStoreError::Message(error.0))?;
        let aliases =
            self.read_portable()?.get("providerIdAliases").and_then(Value::as_object).cloned().unwrap_or_default();
        let resolve = |id: &str| {
            provider_route(&aliases, id)
                .or_else(|| migrate_legacy_pi_provider_id(Some(id)))
                .unwrap_or_else(|| id.to_owned())
        };
        let mut document = slider.to_value();
        if let Some(stops) =
            document.as_object_mut().and_then(|root| root.get_mut("stops")).and_then(Value::as_array_mut)
        {
            for stop in stops {
                if let Some(provider_id) = stop.get("providerId").and_then(Value::as_str).map(str::to_owned)
                    && let Some(record) = stop.as_object_mut()
                {
                    record.insert("providerId", Value::from(resolve(&provider_id)));
                }
            }
        }
        Ok(document)
    }

    /// `setAgentSlider`: replace (or, with null, remove) the Agent Slider in the portable config.
    pub fn set_agent_slider(&self, value: &Value) -> Result<Object, ConfigStoreError> {
        if value.is_null() {
            self.mutate_portable(|root| {
                root.remove("agentSlider");
                Ok(())
            })?;
        } else {
            let slider = self.resolved_slider(value)?;
            self.mutate_portable(|root| {
                root.insert("agentSlider", slider.clone());
                Ok(())
            })?;
        }
        self.get_settings()
    }

    /// `seedAgentSlider`: save a first-run slider only while config.json holds none at all.
    pub fn seed_agent_slider(&self, value: &Value) -> Result<Object, ConfigStoreError> {
        let slider = self.resolved_slider(value)?;
        self.mutate_portable(|root| {
            if !root.contains_key("agentSlider") {
                root.insert("agentSlider", slider.clone());
            }
            Ok(())
        })?;
        self.get_settings()
    }

    /// `resetUserSetup`: clear setup-owned configuration without deleting user-created work.
    /// Skills and workspaces remain; providers, MCP connections, preferences and regenerable
    /// discovery data return to first-launch defaults.
    pub fn reset_user_setup(&self) -> Result<(), ConfigStoreError> {
        self.mutate_portable(|root| {
            root.insert("providers", Value::Array(Vec::new()));
            root.insert("providerIdAliases", Value::Object(Object::new()));
            root.insert("mcpServers", Value::Array(Vec::new()));
            Ok(())
        })?;
        self.mutate_settings_object(|settings| {
            let keys: Vec<String> = settings.keys().cloned().collect();
            for key in keys {
                settings.remove(&key);
            }
            Ok(())
        })?;
        self.stores.model_cache.mutate(|draft| {
            if let Some(root) = draft.as_object_mut() {
                root.insert("byProvider", Value::Object(Object::new()));
            }
            Ok(())
        })?;
        Ok(())
    }

    /// `setSettings`: validate a broad patch, then merge it into settings.json.
    pub fn set_settings(&self, patch: &Value) -> Result<Object, ConfigStoreError> {
        self.require_seeded_for_write()?;
        let Some(patch_object) = patch.as_object() else {
            return Err(ConfigStoreError::Message("Invalid settings patch.".into()));
        };
        for key in ["agentSlider", "subagentModels", "subagentWatchdog"] {
            if patch_object.contains_key(key) {
                return Err(ConfigStoreError::Message(match key {
                    "agentSlider" => "The Agent Slider changes only through its own settings call.".into(),
                    "subagentModels" => "Subagent model settings change only through their own settings call.".into(),
                    _ => "Subagent watchdog settings change only through their own settings call.".into(),
                }));
            }
        }
        if let Some(level) = patch_object.get("lastThinkingLevel")
            && !level.is_null()
            && !level.as_str().is_some_and(aiden_shared::generation_thinking::is_generation_thinking_level)
        {
            return Err(ConfigStoreError::Message("Invalid thinking level.".into()));
        }
        if patch_object.contains_key("webFetch") {
            return Err(ConfigStoreError::Message(
                "Web page settings change only through their own settings call.".into(),
            ));
        }
        if let Some(web_search) = patch_object.get("webSearch")
            && aiden_web::search::registry::parse_web_search_settings(web_search).is_none()
        {
            return Err(ConfigStoreError::Message(
                "Web Search settings must be a supported version 2 document.".into(),
            ));
        }
        let parsed = aiden_settings_core::parse_settings_patch(Some(patch), aiden_core::Platform::current())
            .map_err(|error| ConfigStoreError::Message(error.0))?;
        let aliases = {
            let config = self.read_portable()?;
            config.get("providerIdAliases").and_then(Value::as_object).cloned().unwrap_or_default()
        };
        let resolved_last = patch_object.get("lastProviderId").and_then(Value::as_str).map(|id| {
            provider_route(&aliases, id)
                .or_else(|| migrate_legacy_pi_provider_id(Some(id)))
                .unwrap_or_else(|| id.to_owned())
        });
        let assistant_merge = patch_object.get("assistant").and_then(Value::as_object).cloned();
        let patch_values = patch_object.clone();
        let previous_approval = self
            .read_settings()
            .ok()
            .and_then(|settings| settings.get("approvalMode").and_then(Value::as_str).map(str::to_owned));
        let approval_mode_changed = patch_object
            .get("approvalMode")
            .and_then(Value::as_str)
            .is_some_and(|mode| previous_approval.as_deref() != Some(mode));
        let saved = self
            .stores
            .settings
            .update(
                |document| {
                    let settings = settings_object_mut(document)?;
                    // Web Search has its own versioned seam: a broad patch never replaces a
                    // document this build cannot interpret.
                    if patch_values.contains_key("webSearch")
                        && settings.contains_key("webSearch")
                        && settings
                            .get("webSearch")
                            .and_then(aiden_web::search::registry::parse_web_search_settings)
                            .is_none()
                    {
                        return Err(StoreError::other(
                            "Web Search settings are invalid or from a newer version; repair settings.json before changing them.",
                        ));
                    }
                    let previous_provider = settings.get("lastProviderId").and_then(Value::as_str).map(str::to_owned);
                    let previous_model = settings.get("lastModel").and_then(Value::as_str).map(str::to_owned);
                    for (key, value) in &patch_values {
                        if key == "assistant" {
                            continue;
                        }
                        settings.insert(key.clone(), value.clone());
                    }
                    if let Some(assistant) = &assistant_merge {
                        let mut merged =
                            settings.get("assistant").and_then(Value::as_object).cloned().unwrap_or_default();
                        for (key, value) in assistant {
                            merged.insert(key.clone(), value.clone());
                        }
                        settings.insert("assistant", Value::Object(merged));
                    }
                    for (key, value) in &parsed.settings {
                        settings.insert(key.clone(), value.clone());
                    }
                    for key in &parsed.removed {
                        settings.remove(key);
                    }
                    if let Some(last) = &resolved_last {
                        settings.insert("lastProviderId", Value::from(last.as_str()));
                    }
                    let next_provider = settings.get("lastProviderId").and_then(Value::as_str).map(str::to_owned);
                    let next_model = settings.get("lastModel").and_then(Value::as_str).map(str::to_owned);
                    let model_changed = resolved_last.is_some() && next_provider != previous_provider
                        || patch_values.contains_key("lastModel") && next_model != previous_model;
                    if model_changed && !patch_values.contains_key("lastThinkingLevel") {
                        settings.remove("lastThinkingLevel");
                    }
                    // The store's normalizer runs on load; run it here too so this write's cached
                    // draft matches what the next launch reads (e.g. botMessaging only persists off).
                    let mut document = Object::new();
                    document.insert("settings", Value::Object(settings.clone()));
                    let normalized = aiden_config::normalize::normalize_settings_shape(&Value::Object(document));
                    if let Some(next) = normalized.get("settings").and_then(Value::as_object) {
                        *settings = next.clone();
                    }
                    Ok(settings.clone())
                },
                &|| true,
                None,
            )
            .map_err(ConfigStoreError::from)?;
        if approval_mode_changed {
            self.notify_workspace_listeners();
        }
        Ok(self.public_settings(&saved))
    }

    fn mutate_settings_object(
        &self,
        mutate: impl FnOnce(&mut Object) -> Result<(), StoreError>,
    ) -> Result<Object, ConfigStoreError> {
        self.require_seeded_for_write()?;
        self.stores
            .settings
            .update(
                |document| {
                    let Some(root) = document.as_object_mut() else {
                        return Err(StoreError::other("Invalid settings document."));
                    };
                    if !root.get("settings").is_some_and(Value::is_object) {
                        root.insert("settings", Value::Object(Object::new()));
                    }
                    let Some(settings) = root.get_mut("settings").and_then(Value::as_object_mut) else {
                        return Err(StoreError::other("Invalid settings document."));
                    };
                    mutate(settings)?;
                    Ok(settings.clone())
                },
                &|| true,
                None,
            )
            .map_err(ConfigStoreError::from)
    }

    /// `setModelVisibility`: atomically update one presentation-only preference. Google models
    /// stay hidden while Gemini is limited to transcription.
    ///
    /// # Errors
    /// `setGeminiVoiceSetup`: atomically selects Gemini voice, records its usage scope, and
    /// applies the Google chat-model visibility policy.
    ///
    /// # Errors
    /// A deferred migration or the store's write error.
    pub fn set_gemini_voice_setup(&self, scope: &str, voice_model: &str) -> Result<Object, ConfigStoreError> {
        self.update_settings(|settings| {
            settings.insert("geminiUsageScope", Value::from(scope));
            settings.insert("voiceProvider", Value::from("gemini"));
            settings.insert("voiceModel", Value::from(voice_model));
            let next = aiden_shared::model_visibility::with_provider_policy_hidden(
                settings.get("hiddenModelsByProvider"),
                aiden_shared::google_provider::GOOGLE_PROVIDER_ID,
                scope == "transcription_only",
            )
            .map_err(|error| StoreError::other(error.to_string()))?;
            set_or_remove(settings, "hiddenModelsByProvider", next.map(Value::Object));
            Ok(())
        })
    }

    /// `setGeminiUsageScope`: update Gemini's allowed purpose without changing the active voice
    /// provider.
    ///
    /// # Errors
    /// A deferred migration or the store's write error.
    pub fn set_gemini_usage_scope(&self, scope: &str) -> Result<Object, ConfigStoreError> {
        self.update_settings(|settings| {
            settings.insert("geminiUsageScope", Value::from(scope));
            let next = aiden_shared::model_visibility::with_provider_policy_hidden(
                settings.get("hiddenModelsByProvider"),
                aiden_shared::google_provider::GOOGLE_PROVIDER_ID,
                scope == "transcription_only",
            )
            .map_err(|error| StoreError::other(error.to_string()))?;
            set_or_remove(settings, "hiddenModelsByProvider", next.map(Value::Object));
            Ok(())
        })
    }

    /// An invalid identity, a deferred migration, or the store's write error.
    pub fn set_model_visibility(
        &self,
        provider_id: &str,
        model_id: &str,
        hidden: bool,
    ) -> Result<Object, ConfigStoreError> {
        self.update_settings(|settings| {
            if provider_id == aiden_shared::google_provider::GOOGLE_PROVIDER_ID
                && settings.get("geminiUsageScope").and_then(Value::as_str) == Some("transcription_only")
                && !hidden
            {
                return Ok(());
            }
            let next = aiden_shared::model_visibility::with_model_visibility(
                settings.get("hiddenModelsByProvider"),
                provider_id,
                model_id,
                hidden,
            )
            .map_err(|error| StoreError::other(error.to_string()))?;
            set_or_remove(settings, "hiddenModelsByProvider", next.map(Value::Object));
            Ok(())
        })
    }

    /// `showAllProviderModels`: restore every model for one provider to picker visibility.
    ///
    /// # Errors
    /// A deferred migration or the store's write error.
    pub fn show_all_provider_models(&self, provider_id: &str) -> Result<Object, ConfigStoreError> {
        self.update_settings(|settings| {
            if provider_id == aiden_shared::google_provider::GOOGLE_PROVIDER_ID
                && settings.get("geminiUsageScope").and_then(Value::as_str) == Some("transcription_only")
            {
                return Ok(());
            }
            let next = aiden_shared::model_visibility::without_provider_visibility(
                settings.get("hiddenModelsByProvider"),
                provider_id,
            );
            set_or_remove(settings, "hiddenModelsByProvider", next.map(Value::Object));
            Ok(())
        })
    }

    /// `hideAllProviderModels`: hide every model the provider lists now; later models show.
    ///
    /// # Errors
    /// An invalid identity, a deferred migration, or the store's write error.
    pub fn hide_all_provider_models(
        &self,
        provider_id: &str,
        model_ids: &[String],
    ) -> Result<Object, ConfigStoreError> {
        self.update_settings(|settings| {
            let next = aiden_shared::model_visibility::hide_all_provider_models(
                settings.get("hiddenModelsByProvider"),
                provider_id,
                model_ids,
            )
            .map_err(|error| StoreError::other(error.to_string()))?;
            set_or_remove(settings, "hiddenModelsByProvider", next.map(Value::Object));
            Ok(())
        })
    }

    /// `revealFutureProviderModels`: one-time move off "hidden by default"; each such rule
    /// becomes the list of models it hides today. `true` when it saved.
    ///
    /// # Errors
    /// A deferred migration or the store's write error.
    pub fn reveal_future_provider_models(
        &self,
        models_by_provider: &[(String, Vec<String>)],
    ) -> Result<bool, ConfigStoreError> {
        let mut saved = false;
        self.mutate_settings_object(|settings| {
            let map: HashMap<String, Vec<String>> = models_by_provider.iter().cloned().collect();
            if let Some(next) = aiden_shared::model_visibility::reveal_future_provider_models(
                settings.get("hiddenModelsByProvider"),
                &map,
            ) {
                settings.insert("hiddenModelsByProvider", Value::Object(next));
                saved = true;
            }
            Ok(())
        })?;
        Ok(saved)
    }

    fn set_family_thinking_level(
        &self,
        key: &str,
        family: &aiden_provider_prefs::thinking::ThinkingFamily,
        model_id: &str,
        level: &str,
    ) -> Result<Object, ConfigStoreError> {
        self.update_settings(|settings| {
            let merged = family
                .merge_preference(settings.get(key), model_id, level)
                .map_err(|error| StoreError::other(error.to_string()))?;
            settings.insert(key, Value::Object(merged));
            Ok(())
        })
    }

    /// `setGoogleThinkingLevel`: merge one validated native-Google preference.
    ///
    /// # Errors
    /// An invalid preference, a deferred migration, or the store's write error.
    pub fn set_google_thinking_level(&self, model_id: &str, level: &str) -> Result<Object, ConfigStoreError> {
        self.set_family_thinking_level(
            "googleThinkingByModel",
            &aiden_provider_prefs::thinking::GOOGLE,
            model_id,
            level,
        )
    }

    /// `setCodexThinkingLevel`: merge one validated ChatGPT/Codex preference.
    ///
    /// # Errors
    /// An invalid preference, a deferred migration, or the store's write error.
    pub fn set_codex_thinking_level(&self, model_id: &str, level: &str) -> Result<Object, ConfigStoreError> {
        self.set_family_thinking_level("codexThinkingByModel", &aiden_provider_prefs::thinking::CODEX, model_id, level)
    }

    /// `setAnthropicThinkingLevel`: merge one validated Anthropic preference.
    ///
    /// # Errors
    /// An invalid preference, a deferred migration, or the store's write error.
    pub fn set_anthropic_thinking_level(&self, model_id: &str, level: &str) -> Result<Object, ConfigStoreError> {
        self.set_family_thinking_level(
            "anthropicThinkingByModel",
            &aiden_provider_prefs::thinking::ANTHROPIC,
            model_id,
            level,
        )
    }

    /// `setProviderThinkingLevel`: persist a Pi-native thinking preference for any other provider.
    ///
    /// # Errors
    /// An invalid preference, a deferred migration, or the store's write error.
    pub fn set_provider_thinking_level(
        &self,
        provider_id: &str,
        model_id: &str,
        level: &str,
    ) -> Result<Object, ConfigStoreError> {
        self.update_settings(|settings| {
            let merged = aiden_provider_prefs::thinking::merge_provider_thinking_preference(
                settings.get("providerThinkingByModel"),
                provider_id,
                model_id,
                level,
            )
            .map_err(|error| StoreError::other(error.to_string()))?;
            settings.insert("providerThinkingByModel", Value::Object(merged));
            Ok(())
        })
    }

    /// `updateAppControl(input, isCurrent, remote, authorize)`: the revision check and the
    /// nested appearance merge happen inside the settings lease, so a stale card never
    /// overwrites a newer choice.
    ///
    /// # Errors
    /// An invalid operation, a disabled or revoked policy, a stale revision, a deferred
    /// migration, or the store's write error.
    pub fn update_app_control(
        &self,
        input: &Value,
        is_current: &dyn Fn() -> bool,
        remote: bool,
        authorize: Option<&dyn Fn() -> Result<(), String>>,
    ) -> Result<Object, ConfigStoreError> {
        let operation = crate::app_controls::parse_app_control_operation(input).map_err(ConfigStoreError::Message)?;
        if operation.control == "memory.workspace" {
            return Err(ConfigStoreError::Message("Workspace memory needs its workspace application service.".into()));
        }
        self.require_seeded_for_write()?;
        let saved = self.stores.settings.update(
            |document| {
                let settings = settings_object_mut(document)?;
                if let Some(authorize) = authorize {
                    authorize().map_err(StoreError::other)?;
                }
                let state = runtime_settings_from(settings);
                if remote && state.get("remoteAppControlsEnabled") != Some(&Value::Bool(true)) {
                    return Err(StoreError::other("Chat controls from paired devices were disabled."));
                }
                if !is_current() || crate::app_controls::app_control_policy(&state) == "disabled" {
                    return Err(StoreError::other("App control authority changed."));
                }
                if crate::app_controls::app_control_revision(&state, None, &operation.control)
                    != operation.expected_revision
                {
                    return Err(StoreError::other("Settings changed. Refresh this control."));
                }
                let control = operation.control.as_str();
                let current_appearance = || -> Result<Value, StoreError> {
                    match settings.get("appearance") {
                        None => Ok(aiden_theme::normalize(&Value::Null).to_value()),
                        Some(raw) => aiden_theme::parse_strict(raw)
                            .map(|config| config.to_value())
                            .map_err(|error| StoreError::other(error.to_string())),
                    }
                };
                if control == "models.newChat" {
                    let (provider_id, model) =
                        crate::app_controls::parse_new_chat_model_value(operation.value.as_str().unwrap_or_default())
                            .ok_or_else(|| StoreError::other("Unsupported model."))?;
                    // A level belongs to its model: another model starts without one.
                    if settings.get("lastProviderId").and_then(Value::as_str) != Some(provider_id.as_str())
                        || settings.get("lastModel").and_then(Value::as_str) != Some(model.as_str())
                    {
                        settings.remove("lastThinkingLevel");
                    }
                    settings.insert("lastProviderId", Value::from(provider_id.as_str()));
                    settings.insert("lastModel", Value::from(model.as_str()));
                } else if control == "appearance.theme" {
                    let preset = operation
                        .value
                        .as_str()
                        .and_then(aiden_theme::PresetId::parse)
                        .ok_or_else(|| StoreError::other("Unsupported color theme."))?;
                    // The same replacement Settings → Appearance makes when a theme is picked.
                    let mut next = current_appearance()?;
                    if let Some(root) = next.as_object_mut() {
                        root.insert(
                            "light",
                            aiden_theme::preset_variant(preset, aiden_theme::Scheme::Light).to_value(),
                        );
                        root.insert("dark", aiden_theme::preset_variant(preset, aiden_theme::Scheme::Dark).to_value());
                    }
                    let parsed =
                        aiden_theme::parse_strict(&next).map_err(|error| StoreError::other(error.to_string()))?;
                    settings.insert("appearance", parsed.to_value());
                } else if let Some(field) = control.strip_prefix("appearance.") {
                    let mut next = current_appearance()?;
                    if let Some(root) = next.as_object_mut() {
                        root.insert(field, operation.value.clone());
                    }
                    let parsed =
                        aiden_theme::parse_strict(&next).map_err(|error| StoreError::other(error.to_string()))?;
                    settings.insert("appearance", parsed.to_value());
                } else if control == "webSearch.enabled" {
                    let raw = settings.get("webSearch").cloned();
                    let current = raw.as_ref().and_then(aiden_web::search::registry::parse_web_search_settings);
                    if raw.is_some() && current.is_none() {
                        return Err(StoreError::other("Web Search settings need repair before changing them."));
                    }
                    let mut next = current.map_or_else(
                        || aiden_web::search::registry::fresh_web_search_settings().to_value(),
                        |current| current.to_value(),
                    );
                    if let Some(root) = next.as_object_mut() {
                        root.insert("enabled", operation.value.clone());
                    }
                    let normalized =
                        aiden_web::search::registry::normalize_web_search_settings(&next).map_err(StoreError::other)?;
                    settings.insert("webSearch", normalized.to_value());
                } else {
                    let key = if control == "memory.enabled" { "memoryEnabled" } else { "skillsEnabled" };
                    settings.insert(key, operation.value.clone());
                }
                Ok(settings.clone())
            },
            is_current,
            None,
        )?;
        Ok(self.public_settings(&saved))
    }

    /// `getCompactionSettings`: the compaction preferences alone, for hot read paths. The
    /// parsed snapshot is reused until the stored document changes.
    ///
    /// # Errors
    /// The store's read error.
    pub fn get_compaction_settings(&self) -> Result<Arc<CompactionSettingsSnapshot>, ConfigStoreError> {
        self.try_ensure_seeded()?;
        let document = self.stores.settings.load()?;
        let mut cached = lock(&self.compaction_snapshot);
        if let Some((source, value)) = cached.as_ref()
            && *source == document
        {
            return Ok(Arc::clone(value));
        }
        let settings =
            own_object(document.as_object().unwrap_or(&Object::new()), "settings").cloned().unwrap_or_default();
        let overrides = settings.get("compactionModelOverrides").and_then(|raw| {
            aiden_generation_core::compaction::parse_compaction_model_overrides(raw).ok().map(|parsed| {
                Value::Object(parsed.iter().map(|(key, budget)| (key.clone(), budget_value(budget))).collect())
            })
        });
        let value = Arc::new(CompactionSettingsSnapshot {
            compaction_engine: aiden_generation_core::compaction::compaction_engine_from(
                settings.get("compactionEngine"),
            ),
            compaction_model_overrides: overrides,
        });
        *cached = Some((document, Arc::clone(&value)));
        Ok(value)
    }

    /// `getWebFetchSettings`: a future or invalid document reads as off.
    ///
    /// # Errors
    /// The store's read error.
    pub fn get_web_fetch_settings(&self) -> Result<Value, ConfigStoreError> {
        let stored = self.read_settings()?;
        if let Some(parsed) = stored.get("webFetch").and_then(crate::runtime_settings::parse_web_fetch_settings) {
            return Ok(parsed);
        }
        let mut fallback = crate::runtime_settings::default_web_fetch_settings();
        if stored.contains_key("webFetch")
            && let Some(root) = fallback.as_object_mut()
        {
            root.insert("enabled", Value::Bool(false));
        }
        Ok(fallback)
    }

    /// `updateWebFetchSettings`: atomically update only the `web_fetch` document.
    ///
    /// # Errors
    /// A stored document this build cannot read, an unsupported result, a deferred migration,
    /// or the store's write error.
    pub fn update_web_fetch_settings(&self, mutate: impl FnOnce(Value) -> Value) -> Result<Value, ConfigStoreError> {
        let saved = self.mutate_settings_object(|settings| {
            let current = settings.get("webFetch").and_then(crate::runtime_settings::parse_web_fetch_settings);
            if current.is_none() && settings.contains_key("webFetch") {
                return Err(StoreError::other(
                    "Web page settings are invalid or from a newer version; repair settings.json before changing them.",
                ));
            }
            let next = crate::runtime_settings::parse_web_fetch_settings(&mutate(
                current.unwrap_or_else(crate::runtime_settings::default_web_fetch_settings),
            ))
            .ok_or_else(|| StoreError::other("Web page settings must be a supported version 1 document."))?;
            settings.insert("webFetch", next);
            Ok(())
        })?;
        Ok(saved
            .get("webFetch")
            .and_then(crate::runtime_settings::parse_web_fetch_settings)
            .unwrap_or_else(crate::runtime_settings::default_web_fetch_settings))
    }

    /// `hidesFutureModels`: whether an earlier Hide all still hides models added later.
    pub fn hides_future_models(&self) -> Result<bool, ConfigStoreError> {
        let settings = self.read_settings()?;
        Ok(aiden_shared::model_visibility::hides_future_models(settings.get("hiddenModelsByProvider")))
    }

    /// `getAnalyticsState`: machine-local consent, never exposed through `settings:get`.
    pub fn get_analytics_state(&self) -> Result<aiden_analytics::consent::AnalyticsState, ConfigStoreError> {
        self.try_ensure_seeded()?;
        let document = self.stores.settings.load()?;
        Ok(aiden_analytics::consent::parse_analytics_state(document.get("analytics")))
    }

    /// `updateAnalyticsState`.
    pub fn update_analytics_state(
        &self,
        mutate: impl FnOnce(aiden_analytics::consent::AnalyticsState) -> aiden_analytics::consent::AnalyticsState,
    ) -> Result<aiden_analytics::consent::AnalyticsState, ConfigStoreError> {
        self.require_seeded_for_write()?;
        self.stores
            .settings
            .update(
                |document| {
                    let Some(root) = document.as_object_mut() else {
                        return Err(StoreError::other("Invalid settings document."));
                    };
                    let current = aiden_analytics::consent::parse_analytics_state(root.get("analytics"));
                    let next = mutate(current);
                    root.insert("analytics", next.to_value());
                    Ok(next)
                },
                &|| true,
                None,
            )
            .map_err(ConfigStoreError::from)
    }

    /// `getWebSearchSettings`: the normalized Web Search document after startup migration. A
    /// present but unsupported/future document is projected closed for runtime callers.
    pub fn get_web_search_settings(&self) -> Result<Value, ConfigStoreError> {
        let settings = self.read_settings()?;
        if let Some(current) =
            settings.get("webSearch").and_then(aiden_web::search::registry::parse_web_search_settings)
        {
            return Ok(current.to_value());
        }
        let mut fresh = aiden_web::search::registry::fresh_web_search_settings();
        fresh.enabled = false;
        Ok(fresh.to_value())
    }

    /// `updateWebSearchSettings`: atomically update only Web Search settings.
    pub fn update_web_search_settings(&self, mutate: impl FnOnce(Value) -> Value) -> Result<Object, ConfigStoreError> {
        let current_settings = self.read_settings()?;
        let has_web_search = current_settings.contains_key("webSearch");
        let current =
            current_settings.get("webSearch").and_then(aiden_web::search::registry::parse_web_search_settings);
        if current.is_none() && has_web_search {
            return Err(ConfigStoreError::Message(
                "Web Search settings are invalid or from a newer version; repair settings.json before changing them."
                    .into(),
            ));
        }
        let next = mutate(current.map_or_else(
            || aiden_web::search::registry::fresh_web_search_settings().to_value(),
            |settings| settings.to_value(),
        ));
        let normalized =
            aiden_web::search::registry::normalize_web_search_settings(&next).map_err(ConfigStoreError::Message)?;
        self.mutate_settings_object(|settings| {
            settings.insert("webSearch", normalized.to_value());
            Ok(())
        })?;
        self.get_settings()
    }

    /// `setCompactionModelBudget`: atomically set or clear one model's budget against the
    /// stored overrides, so concurrent edits to other models are never lost.
    pub fn set_compaction_model_budget(
        &self,
        model_key: &str,
        budget: Option<&Object>,
    ) -> Result<Object, ConfigStoreError> {
        self.mutate_settings_object(|settings| {
            let stored = settings.get("compactionModelOverrides").cloned();
            let mut current: Vec<(String, Value)> = Vec::new();
            if let Some(stored) = &stored {
                let parsed =
                    aiden_generation_core::compaction::parse_compaction_model_overrides(stored).map_err(|_| {
                        StoreError::other(
                            "Model compaction budgets are invalid; repair settings.json before changing them.",
                        )
                    })?;
                for (key, budget) in &parsed {
                    current.push((key.clone(), budget_value(budget)));
                }
            }
            let mut next: Object = current.into_iter().collect();
            match budget.filter(|budget| !budget.is_empty()) {
                Some(budget) => {
                    next.insert(model_key, Value::Object(budget.clone()));
                }
                None => {
                    next.remove(model_key);
                }
            }
            let parsed = aiden_generation_core::compaction::parse_compaction_model_overrides(&Value::Object(next))
                .map_err(|_| StoreError::other("Invalid model compaction budget."))?;
            if parsed.is_empty() {
                settings.remove("compactionModelOverrides");
            } else {
                let mut out = Object::new();
                for (key, budget) in &parsed {
                    out.insert(key.clone(), budget_value(budget));
                }
                settings.insert("compactionModelOverrides", Value::Object(out));
            }
            Ok(())
        })
    }

    /// `listWorkspaces`: machine-local, gated on the same seeding as every other read.
    pub fn list_workspaces(&self) -> Result<Vec<Value>, ConfigStoreError> {
        // A deferred migration still reads: unsafe records load hidden, never as an error.
        self.try_ensure_seeded()?;
        Ok(self.stores.list_workspaces()?)
    }

    /// `getWorkspace`.
    pub fn get_workspace(&self, id: &str) -> Result<Option<Value>, ConfigStoreError> {
        self.try_ensure_seeded()?;
        Ok(self.stores.get_workspace(id)?)
    }

    /// `saveWorkspace`: insert or update a workspace (upsert by id).
    pub fn save_workspace(&self, workspace: &Value) -> Result<Value, ConfigStoreError> {
        self.require_seeded_for_write()?;
        self.stores.save_workspace(workspace, None).map_err(|error| ConfigStoreError::Message(error.to_string()))
    }

    /// `removeWorkspace`: never leaves the app without a workspace.
    pub fn remove_workspace(&self, id: &str) -> Result<(), ConfigStoreError> {
        self.require_seeded_for_write()?;
        self.stores.remove_workspace(id).map_err(|error| ConfigStoreError::Message(error.to_string()))?;
        self.notify_workspace_listeners();
        Ok(())
    }

    /// `listMcpServers`.
    pub fn list_mcp_servers(&self) -> Result<Vec<Value>, ConfigStoreError> {
        Ok(self.read_portable()?.get("mcpServers").and_then(Value::as_array).cloned().unwrap_or_default())
    }

    /// `saveMcpServer`: insert or update a server (upsert by id).
    pub fn save_mcp_server(&self, server: &Value) -> Result<Value, ConfigStoreError> {
        self.upsert_portable_list("mcpServers", server)
    }

    /// `removeMcpServer`.
    pub fn remove_mcp_server(&self, id: &str) -> Result<(), ConfigStoreError> {
        self.remove_from_portable_list("mcpServers", id)
    }

    /// `listSkills`.
    pub fn list_skills(&self) -> Result<Vec<Value>, ConfigStoreError> {
        Ok(self.read_portable()?.get("skills").and_then(Value::as_array).cloned().unwrap_or_default())
    }

    /// `saveSkill`: insert or update a skill (upsert by id).
    pub fn save_skill(&self, skill: &Value) -> Result<Value, ConfigStoreError> {
        self.upsert_portable_list("skills", skill)
    }

    /// `removeSkill`.
    pub fn remove_skill(&self, id: &str) -> Result<(), ConfigStoreError> {
        self.remove_from_portable_list("skills", id)
    }

    fn upsert_portable_list(&self, field: &str, entry: &Value) -> Result<Value, ConfigStoreError> {
        let id = entry.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        self.mutate_portable(|root| {
            let mut list = root.get(field).and_then(Value::as_array).cloned().unwrap_or_default();
            match list.iter().position(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str())) {
                Some(index) => {
                    let mut record = list[index].as_object().cloned().unwrap_or_default();
                    if let Some(entry) = entry.as_object() {
                        for (key, value) in entry {
                            record.insert(key.clone(), value.clone());
                        }
                    }
                    list[index] = Value::Object(record);
                }
                None => list.push(entry.clone()),
            }
            root.insert(field, Value::Array(list));
            Ok(entry.clone())
        })
    }

    fn remove_from_portable_list(&self, field: &str, id: &str) -> Result<(), ConfigStoreError> {
        self.mutate_portable(|root| {
            let list: Vec<Value> = root
                .get(field)
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter().filter(|item| item.get("id").and_then(Value::as_str) != Some(id)).cloned().collect()
                })
                .unwrap_or_default();
            root.insert(field, Value::Array(list));
            Ok(())
        })?;
        Ok(())
    }

    fn mutate_portable<R>(
        &self,
        mutation: impl FnOnce(&mut Object) -> Result<R, StoreError>,
    ) -> Result<R, ConfigStoreError> {
        self.require_seeded_for_write()?;
        if self.stores.portable.loaded_from_corrupt_file()? {
            return Err(ConfigStoreError::Message(
                "Portable config contains invalid JSON; fix ~/.aiden/config.json first.".into(),
            ));
        }
        self.stores
            .portable
            .update(
                |draft| {
                    let loaded = draft.clone();
                    self.note_retired_mcp_servers(&loaded);
                    let normalized = normalize_portable_config(draft);
                    if normalized.unsafe_ {
                        return Err(StoreError::other(
                            "Portable config is malformed; edit ~/.aiden/config.json before changing it.",
                        ));
                    }
                    *draft = Value::Object(normalized.config);
                    let root = draft.as_object_mut().ok_or_else(|| StoreError::other("Invalid portable config."))?;
                    let result = mutation(root)?;
                    let mutated = normalize_portable_config(draft);
                    if mutated.unsafe_ {
                        return Err(StoreError::other("The requested change would create an invalid portable config."));
                    }
                    *draft = Value::Object(mutated.config);
                    Ok(result)
                },
                &|| true,
                None,
            )
            .map_err(ConfigStoreError::from)
    }

    fn read_model_cache(&self) -> Result<Object, ConfigStoreError> {
        self.try_ensure_seeded()?;
        Ok(self.stores.model_cache.load()?.as_object().cloned().unwrap_or_default())
    }

    fn to_provider(&self, stored: &Object, aliases: &Object) -> Value {
        let mut provider = stored.clone();
        let snapshot = connection_snapshot(&Value::Object(stored.clone()));
        let has_key = self
            .secrets
            .get_provider_key(
                provider.get("id").and_then(Value::as_str).unwrap_or_default(),
                &aiden_json::to_string(&Value::Object(snapshot)),
            )
            .is_some();
        provider.insert("hasKey", Value::Bool(has_key));
        let id = provider.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let legacy: Vec<Value> = aliases
            .iter()
            .filter(|(source, _)| provider_route(aliases, source).as_deref() == Some(id.as_str()))
            .map(|(source, _)| Value::from(source.as_str()))
            .collect();
        provider.insert("legacyIds", Value::Array(legacy));
        Value::Object(provider)
    }

    /// `listProviders`: intent + cache, with credential presence and legacy ids.
    pub fn list_providers(&self) -> Result<Vec<Value>, ConfigStoreError> {
        let config = self.read_portable()?;
        let cache = self.read_model_cache()?;
        let aliases = config.get("providerIdAliases").and_then(Value::as_object).cloned().unwrap_or_default();
        let by_provider = cache.get("byProvider").and_then(Value::as_object).cloned().unwrap_or_default();
        Ok(config
            .get("providers")
            .and_then(Value::as_array)
            .map(|providers| {
                providers
                    .iter()
                    .filter_map(Value::as_object)
                    .map(|intent| {
                        let id = intent.get("id").and_then(Value::as_str).unwrap_or_default();
                        let entry = by_provider.get(id).and_then(Value::as_object);
                        let composed = compose_stored_provider(intent, entry);
                        self.to_provider(&composed, &aliases)
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// `listStoredProviders`: configured providers without credential presence.
    pub fn list_stored_providers(&self) -> Result<Vec<Value>, ConfigStoreError> {
        let config = self.read_portable()?;
        let cache = self.read_model_cache()?;
        let by_provider = cache.get("byProvider").and_then(Value::as_object).cloned().unwrap_or_default();
        Ok(config
            .get("providers")
            .and_then(Value::as_array)
            .map(|providers| {
                providers
                    .iter()
                    .filter_map(Value::as_object)
                    .map(|intent| {
                        let id = intent.get("id").and_then(Value::as_str).unwrap_or_default();
                        Value::Object(compose_stored_provider(intent, by_provider.get(id).and_then(Value::as_object)))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// `getProvider`.
    pub fn get_provider(&self, id: &str) -> Result<Option<Value>, ConfigStoreError> {
        let config = self.read_portable()?;
        let Some(intent) = config
            .get("providers")
            .and_then(Value::as_array)
            .and_then(|providers| providers.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id)))
            .and_then(Value::as_object)
        else {
            return Ok(None);
        };
        let cache = self.read_model_cache()?;
        let entry =
            cache.get("byProvider").and_then(Value::as_object).and_then(|m| m.get(id)).and_then(Value::as_object);
        Ok(Some(Value::Object(compose_stored_provider(intent, entry))))
    }

    /// `saveProvider`: insert or update a provider record (upsert by id).
    pub fn save_provider(&self, provider: &Value) -> Result<Value, ConfigStoreError> {
        let Some(provider) = provider.as_object() else {
            return Err(ConfigStoreError::Message("Invalid provider.".into()));
        };
        if let Err(message) = aiden_config::portable::validate_local_classifier_preference(provider) {
            return Err(ConfigStoreError::Message(message));
        }
        if !aiden_config::portable::is_portable_provider(&Value::Object(provider.clone())) {
            return Err(ConfigStoreError::Message("Invalid provider.".into()));
        }
        let split = split_stored_provider(provider);
        let id = split.intent.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        self.require_seeded_for_write()?;
        if self.stores.portable.loaded_from_corrupt_file()? {
            return Err(ConfigStoreError::Message(
                "Portable config contains invalid JSON; fix ~/.aiden/config.json first.".into(),
            ));
        }
        let intent = split.intent.clone();
        let explicit_metadata = provider.get("modelMetadata").is_some();
        let stored = self.stores.portable.update(
            |draft| {
                let normalized = normalize_portable_config(draft);
                if normalized.unsafe_ {
                    return Err(StoreError::other(
                        "Portable config is malformed; edit ~/.aiden/config.json before changing it.",
                    ));
                }
                *draft = Value::Object(normalized.config);
                let Some(root) = draft.as_object_mut() else {
                    return Err(StoreError::other("Invalid portable config document."));
                };
                let mut providers = root.get("providers").and_then(Value::as_array).cloned().unwrap_or_default();
                let index = providers.iter().position(|p| p.get("id").and_then(Value::as_str) == Some(id.as_str()));
                if let Some(index) = index {
                    let mut record = providers[index].as_object().cloned().unwrap_or_default();
                    for (key, value) in &intent {
                        record.insert(key.clone(), value.clone());
                    }
                    if explicit_metadata && !intent.contains_key("customModelOptions") {
                        record.remove("customModelOptions");
                    }
                    providers[index] = Value::Object(record);
                } else {
                    providers.push(Value::Object(intent.clone()));
                }
                root.insert("providers", Value::Array(providers.clone()));
                let mutated = normalize_portable_config(draft);
                if mutated.unsafe_ {
                    return Err(StoreError::other("The requested change would create an invalid portable config."));
                }
                *draft = Value::Object(mutated.config);
                providers
                    .iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(id.as_str()))
                    .and_then(Value::as_object)
                    .cloned()
                    .ok_or_else(|| StoreError::other("Provider was not saved."))
            },
            &|| true,
            None,
        )?;

        let cache = split.cache.clone();
        let entry = self.stores.model_cache.update(
            |draft| {
                let normalized = normalize_provider_model_cache_shape(draft);
                *draft = normalized;
                let Some(root) = draft.as_object_mut() else {
                    return Err(StoreError::other("Invalid provider model cache."));
                };
                if !root.get("byProvider").is_some_and(Value::is_object) {
                    root.insert("byProvider", Value::Object(Object::new()));
                }
                let Some(by_provider) = root.get_mut("byProvider").and_then(Value::as_object_mut) else {
                    return Err(StoreError::other("Invalid provider model cache."));
                };
                let mut merged = by_provider.get(&id).and_then(Value::as_object).cloned().unwrap_or_default();
                for (key, value) in &cache {
                    merged.insert(key.clone(), value.clone());
                }
                by_provider.insert(id.clone(), Value::Object(merged.clone()));
                Ok(merged)
            },
            &|| true,
            None,
        )?;
        let config = self.read_portable()?;
        let aliases = config.get("providerIdAliases").and_then(Value::as_object).cloned().unwrap_or_default();
        Ok(self.to_provider(&compose_stored_provider(&stored, Some(&entry)), &aliases))
    }

    /// `removeProvider`: portable deletion, then every dependent cleanup even if the caller
    /// navigated away.
    pub fn remove_provider(&self, id: &str) -> Result<(), ConfigStoreError> {
        self.remove_provider_guarded(id, &|| true)
    }

    /// `removeProvider(id, isCurrent)`: `is_current` guards only the portable deletion. Once
    /// it commits, every dependent cleanup finishes even if the requesting renderer navigated
    /// away, so recreating this ID can never revive stale cache or visibility state.
    ///
    /// # Errors
    /// A stale request, a deferred migration, or the store's write error.
    pub fn remove_provider_guarded(&self, id: &str, is_current: &dyn Fn() -> bool) -> Result<(), ConfigStoreError> {
        self.require_seeded_for_write()?;
        self.stores.portable.update(
            |draft| {
                let normalized = normalize_portable_config(draft);
                if normalized.unsafe_ {
                    return Err(StoreError::other(
                        "Portable config is malformed; edit ~/.aiden/config.json before changing it.",
                    ));
                }
                *draft = Value::Object(normalized.config);
                if let Some(root) = draft.as_object_mut() {
                    let providers: Vec<Value> = root
                        .get("providers")
                        .and_then(Value::as_array)
                        .map(|providers| {
                            providers
                                .iter()
                                .filter(|p| p.get("id").and_then(Value::as_str) != Some(id))
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default();
                    root.insert("providers", Value::Array(providers));
                }
                Ok(())
            },
            is_current,
            None,
        )?;
        self.stores.model_cache.mutate(|draft| {
            if let Some(by_provider) =
                draft.as_object_mut().and_then(|root| root.get_mut("byProvider")).and_then(Value::as_object_mut)
            {
                by_provider.remove(id);
            }
            Ok(())
        })?;
        self.stores.settings.mutate(|draft| {
            if let Some(settings) =
                draft.as_object_mut().and_then(|root| root.get_mut("settings")).and_then(Value::as_object_mut)
            {
                let hidden = aiden_shared::model_visibility::without_provider_visibility(
                    settings.get("hiddenModelsByProvider"),
                    id,
                );
                set_or_remove(settings, "hiddenModelsByProvider", hidden.map(Value::Object));
                let pinned = aiden_provider_prefs::model_preferences::without_provider_pinned_models(
                    settings
                        .get("pinnedModels")
                        .and_then(Value::as_array)
                        .map(|models| {
                            models.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<String>>()
                        })
                        .as_deref(),
                    id,
                );
                if let Some(pinned) = pinned {
                    settings.insert("pinnedModels", Value::Array(pinned.into_iter().map(Value::from).collect()));
                }
                let recent = aiden_provider_prefs::model_preferences::without_provider_recent_models(
                    settings
                        .get("recentModels")
                        .and_then(Value::as_array)
                        .map(|models| {
                            models.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<String>>()
                        })
                        .as_deref(),
                    id,
                );
                if let Some(recent) = recent {
                    settings.insert("recentModels", Value::Array(recent.into_iter().map(Value::from).collect()));
                }
            }
            Ok(())
        })?;
        self.secrets.delete_provider_key_with_quarantine(id);
        Ok(())
    }

    /// `resolveProviderId`: the portable alias chain, then the built-in Pi rename.
    pub fn resolve_provider_id(&self, id: Option<&str>) -> Result<Option<String>, ConfigStoreError> {
        let Some(id) = id.filter(|id| !id.is_empty()) else { return Ok(None) };
        let config = self.read_portable()?;
        let aliases = config.get("providerIdAliases").and_then(Value::as_object).cloned().unwrap_or_default();
        Ok(provider_route(&aliases, id).or_else(|| migrate_legacy_pi_provider_id(Some(id))))
    }
}

/// `providerConnectionSnapshot`: the credential-binding identity of a provider.
pub fn connection_snapshot(provider: &Value) -> Object {
    let mut snapshot = Object::new();
    for key in ["id", "kind", "baseUrl", "needsKey"] {
        if let Some(value) = provider.get(key) {
            snapshot.insert(key, value.clone());
        }
    }
    snapshot
}

pub(crate) fn budget_value(budget: &aiden_generation_core::compaction::CompactionModelBudget) -> Value {
    let mut entry = Object::new();
    if let Some(reserve) = budget.reserve_tokens {
        entry.insert("reserveTokens", Value::Number(reserve));
    }
    if let Some(keep) = budget.keep_recent_tokens {
        entry.insert("keepRecentTokens", Value::Number(keep));
    }
    Value::Object(entry)
}
