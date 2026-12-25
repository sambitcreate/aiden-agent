//! `createPortableConfigStores` (`portable-config-core.ts:1304-2130`): the four documents, the
//! README seed and the startup migration onto the `~/.aiden` split.
//!
//! v0.1 completes the migration only for a profile that is already split (`aidenDirMigratedAt`
//! set) or fresh (no local `config.json`). A legacy pre-split profile, or any state where TS
//! would defer, is left for the Electron app: [`PortableConfigStores::ensure_migrated`] returns
//! [`Migration::Deferred`] and [`PortableConfigStores::writable`] stays false, so callers only
//! read (storage.md 3.6).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::store::{CacheFence, Hook};
use aiden_fs::{DataStore, DataStoreOptions, RealStorageIo, StorageIo, StoreError};
use aiden_json::{Object, Value};
use aiden_providers::portable_provider::split_stored_provider;

use crate::guards::{
    Guard, is_configured_skill_list, is_provider_alias_map, mcp_server_list_guard, provider_alias_sources_are_inactive,
};
use crate::normalize::{
    empty_portable_config, is_local_config_shape_safe, normalize_local_config_shape, normalize_portable_skill_bounds,
    normalize_provider_model_cache_shape, normalize_settings_shape, portable_skill_bounds_are_safe,
};
use crate::portable::{
    append_missing_by_id, append_missing_settings, ensure_complete_legacy_archive, has_sensitive_provider_url,
    is_portable_provider_list, legacy_archive_state, merge_provider_model_cache_entries, normalize_legacy_mcp_servers,
    normalize_legacy_skills, normalize_stored_provider, same_provider_connection, unique_by_id,
    without_retired_mcp_servers,
};
use crate::protect::{ArchivePublications, Protector};

/// `PORTABLE_CONFIG_FILENAME` / `LOCAL_CONFIG_FILENAME`.
pub const CONFIG_FILENAME: &str = "config.json";
/// `SETTINGS_FILENAME`.
pub const SETTINGS_FILENAME: &str = "settings.json";
/// `PROVIDER_MODEL_CACHE_FILENAME`.
pub const PROVIDER_MODEL_CACHE_FILENAME: &str = "provider-model-cache.json";
/// `PORTABLE_README_FILENAME`.
pub const PORTABLE_README_FILENAME: &str = "README.md";
/// `PORTABLE_CONFIG_MAX_BYTES`.
pub const PORTABLE_CONFIG_MAX_BYTES: u64 = 32 * 1024 * 1024;
/// `LEGACY_CONFIG_ARCHIVE_SUFFIX`.
pub const LEGACY_CONFIG_ARCHIVE_SUFFIX: &str = ".pre-aiden-dir";

/// `portableReadme()`, byte for byte.
pub const PORTABLE_README: &str = include_str!("portable-readme.md");

/// Where the documents live.
#[derive(Debug, Clone)]
pub struct ConfigRoots {
    /// The portable root (`~/.aiden` or `AIDEN_CONFIG_DIR`).
    pub portable: PathBuf,
    /// Electron's userData.
    pub user_data: PathBuf,
    /// The home folder (a portable root that resolves to it is refused).
    pub home: PathBuf,
}

/// Test and feature hooks (`StorePublishTestHooks`); feature owners install their
/// authority-invalidation callbacks here (storage.md 3.5).
#[derive(Default, Clone)]
pub struct StoreHooks {
    /// `beforePortableExternalCacheCommit`.
    pub before_portable_external_cache_commit: Option<CacheFence<Value>>,
    /// `beforePortableWritePublish`.
    pub before_portable_write_publish: Option<CacheFence<Value>>,
    /// `afterPortableWritePublish`.
    pub after_portable_write_publish: Option<CacheFence<Value>>,
    /// After a published write of `<userData>/config.json`, which holds the workspaces.
    pub after_local_write_publish: Option<CacheFence<Value>>,
    /// `beforeSettingsExternalCacheCommit`.
    pub before_settings_external_cache_commit: Option<CacheFence<Value>>,
    /// `beforeSettingsWritePublish`.
    pub before_settings_write_publish: Option<CacheFence<Value>>,
    /// `afterSettingsWritePublish`.
    pub after_settings_write_publish: Option<CacheFence<Value>>,
    /// `beforeProviderModelExternalCacheCommit`.
    pub before_model_cache_external_commit: Option<CacheFence<Value>>,
    /// `beforeProviderModelWritePublish`.
    pub before_model_cache_write_publish: Option<CacheFence<Value>>,
    /// `afterProviderModelWritePublish`.
    pub after_model_cache_write_publish: Option<CacheFence<Value>>,
    /// `beforeLocalProtectedPublish`.
    pub before_local_protected_publish: Option<Hook>,
    /// `beforeLegacyArchive`: a test seam between publishing the split and archiving the source.
    pub before_legacy_archive: Option<Hook>,
    /// Clock for `aidenDirMigratedAt` and rescue names; [`SystemClock`] when absent.
    pub clock: Option<Arc<dyn Clock>>,
    /// Ids for staging names; [`RandomIds`] when absent.
    pub ids: Option<Arc<dyn IdSource>>,
}

/// What `ensureMigrated` concluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Migration {
    /// The profile is on the split layout; writes are allowed.
    Complete,
    /// The profile needs a migration this build does not run; the stores are read-only.
    Deferred,
}

/// The four stores.
pub struct PortableConfigStores {
    /// `~/.aiden/config.json`.
    pub portable: DataStore<Value>,
    /// `<userData>/settings.json`.
    pub settings: DataStore<Value>,
    /// `<userData>/config.json`.
    pub local: DataStore<Value>,
    /// `<userData>/provider-model-cache.json`.
    pub model_cache: DataStore<Value>,
    roots: ConfigRoots,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    before_legacy_archive: Option<Hook>,
    migrated: AtomicBool,
    protect_portable: ProtectHook,
    archive_publications: Arc<ArchivePublications>,
}

pub(crate) type ProtectHook = Arc<dyn Fn(&[PathBuf]) -> Result<(), StoreError> + Send + Sync>;

impl PortableConfigStores {
    /// `createPortableConfigStores(portableRoot, localRoot, hooks)`.
    pub fn new(roots: ConfigRoots, hooks: StoreHooks) -> Self {
        Self::with_storage_io(roots, hooks, Arc::new(RealStorageIo))
    }

    /// [`PortableConfigStores::new`] over an injectable filesystem (tests: uid, syscall counts,
    /// a file added between the protect scan and its signature capture).
    pub fn with_storage_io(roots: ConfigRoots, hooks: StoreHooks, io: Arc<dyn StorageIo>) -> Self {
        let clock: Arc<dyn Clock> = hooks.clock.clone().unwrap_or_else(|| Arc::new(SystemClock::new()));
        let ids: Arc<dyn IdSource> = hooks.ids.clone().unwrap_or_else(|| Arc::new(RandomIds));
        let base = || DataStoreOptions::<Value> { clock: clock.clone(), ids: ids.clone(), ..Default::default() };
        let archive_publications = Arc::new(ArchivePublications::default());
        let protect = |root: PathBuf, portable_directory: bool| {
            Protector::new(
                root,
                roots.home.clone(),
                portable_directory,
                Arc::clone(&io),
                Arc::clone(&archive_publications),
            )
        };
        let protect_portable = protect(roots.portable.clone(), true).hook();
        let protect_local = protect(roots.user_data.clone(), false).hook();
        let portable = DataStore::at(
            CONFIG_FILENAME,
            empty_portable_config(),
            roots.portable.clone(),
            DataStoreOptions {
                before_access: Some(protect_portable.clone()),
                file_mode: Some(0o600),
                max_bytes: Some(PORTABLE_CONFIG_MAX_BYTES),
                normalize: Some(Arc::new(normalize_portable_skill_bounds)),
                is_safe: Some(Arc::new(portable_skill_bounds_are_safe)),
                preserve_corrupt_file: true,
                reload_before_write: true,
                reject_corrupt_write: true,
                reject_unsafe_write: true,
                reject_external_changes: true,
                before_external_cache_commit: hooks.before_portable_external_cache_commit.clone(),
                before_write_publish: hooks.before_portable_write_publish.clone(),
                after_write_publish: hooks.after_portable_write_publish.clone(),
                ..base()
            },
        );
        let settings = DataStore::at(
            SETTINGS_FILENAME,
            aiden_json::json!({ "settings": {} }),
            roots.user_data.clone(),
            DataStoreOptions {
                normalize: Some(Arc::new(normalize_settings_shape)),
                preserve_corrupt_file: true,
                reload_before_write: true,
                reject_corrupt_write: true,
                reject_external_changes: true,
                before_external_cache_commit: hooks.before_settings_external_cache_commit.clone(),
                before_write_publish: hooks.before_settings_write_publish.clone(),
                after_write_publish: hooks.after_settings_write_publish.clone(),
                ..base()
            },
        );
        let local = DataStore::at(
            CONFIG_FILENAME,
            aiden_json::json!({ "workspaces": [], "seeded": false }),
            roots.user_data.clone(),
            DataStoreOptions {
                before_access: Some(protect_local),
                file_mode: Some(0o600),
                max_bytes: Some(PORTABLE_CONFIG_MAX_BYTES),
                normalize: Some(Arc::new(normalize_local_config_shape)),
                is_safe: Some(Arc::new(is_local_config_shape_safe)),
                reload_before_write: true,
                reject_corrupt_write: true,
                reject_unsafe_write: true,
                reject_external_changes: true,
                before_protected_publish: hooks.before_local_protected_publish.clone(),
                after_write_publish: hooks.after_local_write_publish.clone(),
                ..base()
            },
        );
        let model_cache = DataStore::at(
            PROVIDER_MODEL_CACHE_FILENAME,
            aiden_json::json!({ "byProvider": {} }),
            roots.user_data.clone(),
            DataStoreOptions {
                normalize: Some(Arc::new(normalize_provider_model_cache_shape)),
                preserve_corrupt_file: false,
                before_external_cache_commit: hooks.before_model_cache_external_commit.clone(),
                before_write_publish: hooks.before_model_cache_write_publish.clone(),
                after_write_publish: hooks.after_model_cache_write_publish.clone(),
                ..base()
            },
        );
        Self {
            portable,
            settings,
            local,
            model_cache,
            roots,
            clock,
            ids,
            before_legacy_archive: hooks.before_legacy_archive.clone(),
            migrated: AtomicBool::new(false),
            protect_portable,
            archive_publications,
        }
    }

    /// The store clock in milliseconds (`Date.now()` at the injection point).
    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// The roots these stores use.
    pub fn roots(&self) -> &ConfigRoots {
        &self.roots
    }

    /// Whether the profile is on the split layout, so the stores may be written.
    pub fn writable(&self) -> bool {
        self.migrated.load(Ordering::SeqCst)
    }

    /// `ensureReadme`: seed `README.md` with `wx`; never overwrite or follow an existing one.
    pub fn ensure_readme(&self) -> Result<(), StoreError> {
        // TS `protectPortable()` without arguments reuses the portable store's live owned paths,
        // so a publication in flight both bypasses the signature cache and approves its alias.
        (self.protect_portable)(&self.portable.owned_publication_paths())?;
        let target = self.roots.portable.join(PORTABLE_README_FILENAME);
        let opened = OpenOptions::new().write(true).create_new(true).mode(0o666).open(&target);
        match opened {
            Ok(mut file) => {
                file.write_all(PORTABLE_README.as_bytes()).map_err(|e| StoreError::io(&e, "write", &target))
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(StoreError::io(&e, "open", &target)),
        }
    }

    fn defer(&self) -> Result<Migration, StoreError> {
        self.ensure_readme()?;
        Ok(Migration::Deferred)
    }

    /// `ensureMigrated`, for already-split and fresh profiles. Any failure is a read-only
    /// startup, as in TS.
    pub fn ensure_migrated(&self) -> Migration {
        if self.writable() {
            return Migration::Complete;
        }
        match self.run_migration() {
            Ok(Migration::Complete) => {
                self.migrated.store(true, Ordering::SeqCst);
                Migration::Complete
            }
            _ => Migration::Deferred,
        }
    }

    fn run_migration(&self) -> Result<Migration, StoreError> {
        let legacy_path = self.local.path()?;
        let archive_path =
            std::path::PathBuf::from(format!("{}{}", legacy_path.to_string_lossy(), LEGACY_CONFIG_ARCHIVE_SUFFIX));
        // The legacy file *is* `<localRoot>/config.json`, so this read sees the pre-split
        // superset. The extra keys survive the cast and are picked off below before the file is
        // slimmed.
        let loaded = self.local.load()?;
        if self.local.loaded_from_corrupt_file()? || self.local.loaded_from_unsafe_file()? {
            return self.defer();
        }
        let loaded_legacy_contents = self.local.loaded_disk_contents()?;
        let Some(loaded_obj) = loaded.as_object().cloned() else { return self.defer() };
        if loaded_obj.get("aidenDirMigratedAt").is_some_and(|v| v.as_f64().is_some()) {
            return Ok(Migration::Complete);
        }

        let portable_path = self.portable.path()?;
        let portable_exists = fs::symlink_metadata(&portable_path).is_ok();
        let loaded_portable = if portable_exists { self.portable.load()? } else { Value::Object(Object::new()) };
        if portable_exists && self.portable.loaded_from_corrupt_file()? {
            return self.defer();
        }
        if portable_exists {
            // `!isRecord(loadedPortable)`: a valid-JSON non-object (`null`, `[]`) is preserved and
            // defers, exactly like a corrupt file. The normalizer would otherwise have turned it
            // into `{}` before this check could see it.
            let raw_is_record = self
                .portable
                .loaded_disk_contents()?
                .and_then(|bytes| std::str::from_utf8(&bytes).ok().and_then(|text| aiden_json::parse(text).ok()))
                .is_some_and(|value| value.is_object());
            if !raw_is_record {
                return self.defer();
            }
        }
        let Some(existing) = loaded_portable.as_object().cloned() else { return self.defer() };
        let has = |key: &str| existing.contains_key(key);

        let valid_existing_providers = if has("providers") {
            let providers = existing.get("providers").cloned().unwrap_or_default();
            if !is_portable_provider_list(&providers) {
                return self.defer();
            }
            Some(providers.as_array().cloned().unwrap_or_default())
        } else {
            None
        };
        let safe_existing_aliases = if has("providerIdAliases") {
            let aliases = existing.get("providerIdAliases").cloned().unwrap_or_default();
            if !is_provider_alias_map(&aliases) {
                return self.defer();
            }
            Some(aliases.as_object().cloned().unwrap_or_default())
        } else {
            None
        };
        if let (Some(aliases), Some(providers)) = (&safe_existing_aliases, &valid_existing_providers)
            && !provider_alias_sources_are_inactive(aliases, providers)
        {
            return self.defer();
        }
        let existing_mcp = existing.get("mcpServers").cloned().map(|value| without_retired_mcp_servers(&value));
        let safe_existing_mcp = match &existing_mcp {
            None => None,
            Some(value) if mcp_server_list_guard(value) == Guard::Valid => {
                Some(value.as_array().cloned().unwrap_or_default())
            }
            Some(_) => return self.defer(),
        };
        let safe_existing_skills = if has("skills") {
            let skills = existing.get("skills").cloned().unwrap_or_default();
            if !is_configured_skill_list(&skills) {
                return self.defer();
            }
            Some(skills.as_array().cloned().unwrap_or_default())
        } else {
            None
        };

        // Do not archive a connection string containing embedded credentials or URL-only state
        // that the portable schema intentionally forbids.
        if loaded_obj
            .get("providers")
            .and_then(Value::as_array)
            .is_some_and(|providers| providers.iter().any(has_sensitive_provider_url))
        {
            return self.defer();
        }
        let legacy_providers = unique_by_id(
            loaded_obj
                .get("providers")
                .and_then(Value::as_array)
                .map(|providers| {
                    providers.iter().filter_map(normalize_stored_provider).map(Value::Object).collect::<Vec<Value>>()
                })
                .unwrap_or_default(),
        );
        let legacy_split: Vec<(Object, Object)> = legacy_providers
            .iter()
            .filter_map(|provider| provider.as_object().map(split_stored_provider))
            .map(|split| (split.intent, split.cache))
            .collect();

        // A retry after an interrupted migration can find a legacy edit made between split
        // publication and archiving. Surface its non-conflicting additions.
        let archive_state = legacy_archive_state(&legacy_path, &archive_path, PORTABLE_CONFIG_MAX_BYTES);
        let recovering_late_legacy_edit =
            portable_exists && archive_state.has_usable_snapshot && !archive_state.matches_source;
        let recovered_provider_intents: Vec<Value> =
            legacy_split.iter().map(|(intent, _)| Value::Object(intent.clone())).collect();
        let portable_providers = match valid_existing_providers.clone() {
            Some(valid) if recovering_late_legacy_edit => append_missing_by_id(&valid, &recovered_provider_intents),
            Some(valid) => valid,
            None => recovered_provider_intents,
        };
        if let Some(aliases) = &safe_existing_aliases
            && !provider_alias_sources_are_inactive(aliases, &portable_providers)
        {
            return self.defer();
        }
        let recovered_mcp = normalize_legacy_mcp_servers(loaded_obj.get("mcpServers"));
        let recovered_skills = normalize_legacy_skills(loaded_obj.get("skills"));
        let aliases = match safe_existing_aliases {
            Some(aliases) => aliases,
            None => match loaded_obj.get("providerIdAliases") {
                Some(value)
                    if is_provider_alias_map(value)
                        && value.as_object().is_some_and(|aliases| {
                            provider_alias_sources_are_inactive(aliases, &portable_providers)
                        }) =>
                {
                    value.as_object().cloned().unwrap_or_default()
                }
                _ => Object::new(),
            },
        };
        let mcp_servers = match safe_existing_mcp {
            Some(servers) if recovering_late_legacy_edit => append_missing_by_id(&servers, &recovered_mcp),
            Some(servers) => servers,
            None => recovered_mcp,
        };
        let skills = match safe_existing_skills {
            Some(skills) if recovering_late_legacy_edit => append_missing_by_id(&skills, &recovered_skills),
            Some(skills) => skills,
            None => recovered_skills,
        };

        let mut next_portable = existing.clone();
        next_portable.insert("providers", Value::Array(portable_providers.clone()));
        next_portable.insert("providerIdAliases", Value::Object(aliases));
        next_portable.insert("mcpServers", Value::Array(mcp_servers));
        next_portable.insert("skills", Value::Array(skills));
        let next_portable = Value::Object(next_portable);
        if aiden_json::to_string(&next_portable) != aiden_json::to_string(&Value::Object(existing)) {
            self.portable.save(next_portable, &|| true)?;
        }

        let portable_by_id: std::collections::HashMap<&str, &Object> = portable_providers
            .iter()
            .filter_map(|intent| {
                intent.as_object().map(|o| (o.get("id").and_then(Value::as_str).unwrap_or_default(), o))
            })
            .filter(|(id, _)| !id.is_empty())
            .collect();
        let mut cacheable: Vec<(String, Object)> = Vec::new();
        for (index, provider) in legacy_providers.iter().enumerate() {
            let Some((intent, cache)) = legacy_split.get(index) else { continue };
            let Some(id) = provider.get("id").and_then(Value::as_str) else { continue };
            let Some(portable_intent) = portable_by_id.get(id) else { continue };
            let has_cache = cache.contains_key("models") || cache.contains_key("modelMetadata");
            if same_provider_connection(portable_intent, intent) && has_cache {
                cacheable.push((id.to_owned(), cache.clone()));
            }
        }
        if !cacheable.is_empty() {
            self.model_cache.update(
                |draft| {
                    let Some(root) = draft.as_object_mut() else {
                        return Err(StoreError::other("Invalid provider model cache."));
                    };
                    if !root.get("byProvider").is_some_and(Value::is_object) {
                        root.insert("byProvider", Value::Object(Object::new()));
                    }
                    if let Some(by_provider) = root.get_mut("byProvider").and_then(Value::as_object_mut) {
                        for (id, cache) in &cacheable {
                            // The legacy copy only fills gaps: a cache this machine already
                            // wrote is newer than the pre-split snapshot.
                            let merged = merge_provider_model_cache_entries(
                                Some(cache),
                                by_provider.get(id).and_then(Value::as_object),
                            );
                            by_provider.insert(id.clone(), Value::Object(merged));
                        }
                    }
                    Ok(())
                },
                &|| true,
                None,
            )?;
        }

        let settings_path = self.settings.path()?;
        let legacy_settings = loaded_obj.get("settings").cloned().unwrap_or_else(|| Value::Object(Object::new()));
        if fs::symlink_metadata(&settings_path).is_err() {
            let document = normalize_settings_shape(&aiden_json::json!({ "settings": legacy_settings }));
            self.settings.save(document, &|| true)?;
        } else if recovering_late_legacy_edit && legacy_settings.as_object().is_some() {
            let recovered = legacy_settings.as_object().cloned().unwrap_or_default();
            self.settings.update(
                |document| {
                    let Some(root) = document.as_object_mut() else {
                        return Err(StoreError::other("Invalid settings document."));
                    };
                    let current = root.get("settings").and_then(Value::as_object).cloned().unwrap_or_default();
                    let merged = normalize_settings_shape(&Value::Object({
                        let mut outer = Object::new();
                        outer.insert("settings", Value::Object(append_missing_settings(&current, &recovered)));
                        outer
                    }));
                    if let Some(settings) = merged.get("settings") {
                        root.insert("settings", settings.clone());
                    }
                    Ok(())
                },
                &|| true,
                None,
            )?;
        }

        self.ensure_readme()?;

        // Consume the legacy file. Archiving is not a courtesy copy: if the pre-split superset
        // stayed at config.json, deleting the portable file would resurrect every provider, MCP
        // server and skill the user has since removed.
        if fs::symlink_metadata(&legacy_path).is_ok() {
            let Some(contents) = loaded_legacy_contents.as_ref() else {
                return Err(StoreError::other("Cannot archive a legacy config that was not loaded from disk."));
            };
            // An archive publication is in flight: a cached protect signature may not stand in
            // for a fresh scan of the config files while the archive is being linked.
            self.archive_publications.hold(archive_path.clone());
            let archived: Result<(), StoreError> = (|| {
                if let Some(hook) = &self.before_legacy_archive {
                    hook()?;
                }
                ensure_complete_legacy_archive(contents, &archive_path, self.clock.as_ref(), self.ids.as_ref())?;
                Ok(())
            })();
            self.archive_publications.release();
            archived?;
        }

        let mut next_local = loaded_obj.clone();
        for key in ["providers", "providerIdAliases", "settings", "mcpServers", "skills"] {
            next_local.remove(key);
        }
        let workspaces = loaded_obj.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default();
        next_local.insert("workspaces", Value::Array(workspaces));
        next_local.insert("seeded", (loaded_obj.get("seeded") == Some(&Value::Bool(true))).into());
        next_local.insert("aidenDirMigratedAt", Value::Number(self.clock.now_ms() as f64));
        let profile_kind = loaded_obj
            .get("webSearchProfileKind")
            .cloned()
            .unwrap_or_else(|| if loaded_legacy_contents.is_none() { "fresh".into() } else { "upgrade".into() });
        next_local.insert("webSearchProfileKind", profile_kind);
        match self.local.save(Value::Object(next_local), &|| true) {
            Ok(()) => Ok(Migration::Complete),
            Err(StoreError::ExternalChange) => Ok(Migration::Deferred),
            Err(e) => Err(e),
        }
    }
}

/// Why a settings patch was not saved.
#[derive(Debug, thiserror::Error)]
pub enum SettingsWriteError {
    /// The profile needs a migration this build does not run.
    #[error("Config migration is deferred; fix ~/.aiden/config.json and restart before changing settings.")]
    ReadOnly,
    /// The store refused or failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl PortableConfigStores {
    /// Merge `patch` into `settings.json`'s `settings` object (keys in place, new keys last),
    /// leaving every other key and document untouched.
    pub fn patch_settings(&self, patch: Object) -> Result<(), SettingsWriteError> {
        if !self.writable() {
            return Err(SettingsWriteError::ReadOnly);
        }
        self.settings.mutate(|document| {
            let Some(root) = document.as_object_mut() else {
                return Err(StoreError::other("Invalid settings document."));
            };
            if !root.get("settings").is_some_and(Value::is_object) {
                root.insert("settings", Value::Object(Object::new()));
            }
            if let Some(settings) = root.get_mut("settings").and_then(Value::as_object_mut) {
                for (key, value) in patch.iter() {
                    settings.insert(key.clone(), value.clone());
                }
            }
            Ok(())
        })?;
        Ok(())
    }
}
