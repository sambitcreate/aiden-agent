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
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::store::{CacheFence, Hook};
use aiden_fs::{
    DataStore, DataStoreOptions, Existing, StoreError, ensure_private_directory, harden_private_file,
    is_data_store_recovery_file,
};
use aiden_json::{Object, Value};

use crate::guards::{
    Guard, is_provider_alias_map, mcp_server_list_guard, portable_provider_list_guard,
    provider_alias_sources_are_inactive,
};
use crate::normalize::{
    empty_portable_config, is_local_config_shape_safe, normalize_local_config_shape, normalize_portable_skill_bounds,
    normalize_provider_model_cache_shape, normalize_settings_shape, portable_skill_bounds_are_safe,
};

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
    /// `beforeSettingsWritePublish`.
    pub before_settings_write_publish: Option<CacheFence<Value>>,
    /// `beforeLocalProtectedPublish`.
    pub before_local_protected_publish: Option<Hook>,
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
    migrated: AtomicBool,
    protect_portable: Protector,
}

type Protector = Arc<dyn Fn(&[PathBuf]) -> Result<(), StoreError> + Send + Sync>;

/// `classifyManagedSecondaryEntry`: rescue copies, conflicts, staged files and DataStore
/// recovery files next to `config.json`, which are hardened with it.
fn is_managed_secondary(entry: &str, portable_directory: bool, config_file: &Path) -> bool {
    use std::sync::LazyLock;
    static PATTERNS: LazyLock<Option<[regex::Regex; 4]>> = LazyLock::new(|| {
        const UUID: &str = "[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}";
        const ISO: &str = r"\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}-\d{3}Z";
        Some([
            regex::Regex::new(&format!(r"^config\.json\.pre-aiden-dir\.recovery-{ISO}-{UUID}$")).ok()?,
            regex::Regex::new(&format!(r"^config\.json\.invalid-{ISO}-[a-f0-9]{{8}}$")).ok()?,
            regex::Regex::new(&format!(r"^config\.json\.conflict-{UUID}$")).ok()?,
            regex::Regex::new(&format!(
                r"^\.config\.json(?:\.pre-aiden-dir(?:\.recovery-{ISO}-{UUID})?)?\.{UUID}\.tmp$"
            ))
            .ok()?,
        ])
    });
    let Some([recovery, invalid, conflict, staged]) = PATTERNS.as_ref() else { return false };
    let archive = !portable_directory && (entry == "config.json.pre-aiden-dir" || recovery.is_match(entry));
    archive
        || invalid.is_match(entry)
        || conflict.is_match(entry)
        || staged.is_match(entry)
        || is_data_store_recovery_file(entry, config_file)
}

/// `protectConfigDirectory` without the signature cache (a syscall optimization).
fn protect_config_directory(
    root: &Path,
    home: &Path,
    portable_directory: bool,
    owned: &[PathBuf],
) -> Result<(), StoreError> {
    let resolution = ensure_private_directory(root, Existing::Harden, home, Path::new("/"))?;
    let file = root.join(CONFIG_FILENAME);
    harden_private_file(&file, owned)?;
    let entries = fs::read_dir(&resolution.canonical).map_err(|e| StoreError::io(&e, "scandir", root))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_managed_secondary(&name, portable_directory, &file) {
            continue;
        }
        let path = root.join(&name);
        if name.starts_with("config.json.pre-aiden-dir")
            && fs::symlink_metadata(&path).map(|m| m.is_dir()).unwrap_or(true)
        {
            continue;
        }
        harden_private_file(&path, owned)?;
    }
    Ok(())
}

impl PortableConfigStores {
    /// `createPortableConfigStores(portableRoot, localRoot, hooks)`.
    pub fn new(roots: ConfigRoots, hooks: StoreHooks) -> Self {
        let clock: Arc<dyn Clock> = hooks.clock.clone().unwrap_or_else(|| Arc::new(SystemClock::new()));
        let ids: Arc<dyn IdSource> = hooks.ids.clone().unwrap_or_else(|| Arc::new(RandomIds));
        let base = || DataStoreOptions::<Value> { clock: clock.clone(), ids: ids.clone(), ..Default::default() };
        let protect = |root: PathBuf, home: PathBuf, portable_directory: bool| {
            Arc::new(move |owned: &[PathBuf]| protect_config_directory(&root, &home, portable_directory, owned))
                as Protector
        };
        let protect_portable = protect(roots.portable.clone(), roots.home.clone(), true);
        let protect_local = protect(roots.user_data.clone(), roots.home.clone(), false);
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
                before_write_publish: hooks.before_settings_write_publish.clone(),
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
            migrated: AtomicBool::new(false),
            protect_portable,
        }
    }

    pub(crate) fn now_ms(&self) -> i64 {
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
        (self.protect_portable)(&[])?;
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
        let loaded = self.local.load()?;
        if self.local.loaded_from_corrupt_file()? || self.local.loaded_from_unsafe_file()? {
            return self.defer();
        }
        if loaded.get("aidenDirMigratedAt").and_then(Value::as_f64).is_some() {
            return Ok(Migration::Complete);
        }
        if self.local.loaded_disk_contents()?.is_some() {
            // A pre-split local config: the legacy split is ported in v0.2.
            return self.defer();
        }
        // Fresh profile.
        let portable_path = self.portable.path()?;
        let portable_exists = fs::symlink_metadata(&portable_path).is_ok();
        let existing = if portable_exists { self.portable.load()? } else { Value::Object(Object::new()) };
        if portable_exists && self.portable.loaded_from_corrupt_file()? {
            return self.defer();
        }
        let Some(existing_obj) = existing.as_object() else { return self.defer() };
        let guard_ok =
            |key: &str, guard: &dyn Fn(&Value) -> Guard| existing_obj.get(key).is_none_or(|v| guard(v) == Guard::Valid);
        if !guard_ok("providers", &portable_provider_list_guard) || !guard_ok("mcpServers", &mcp_server_list_guard) {
            return self.defer();
        }
        let providers = existing_obj.get("providers").and_then(Value::as_array).cloned().unwrap_or_default();
        let aliases = match existing_obj.get("providerIdAliases") {
            Some(a) if !is_provider_alias_map(a) => return self.defer(),
            Some(a) => a.as_object().cloned().unwrap_or_default(),
            None => Object::new(),
        };
        if !provider_alias_sources_are_inactive(&aliases, &providers) {
            return self.defer();
        }
        if existing_obj.get("skills").is_some_and(|s| !crate::guards::is_configured_skill_list(s)) {
            return self.defer();
        }
        let mut next = existing_obj.clone();
        next.insert("providers", Value::Array(providers));
        next.insert("providerIdAliases", Value::Object(aliases));
        let mcp = existing_obj.get("mcpServers").cloned().unwrap_or(Value::Array(Vec::new()));
        next.insert("mcpServers", mcp);
        let skills = existing_obj.get("skills").cloned().unwrap_or(Value::Array(Vec::new()));
        next.insert("skills", skills);
        let next = Value::Object(next);
        if aiden_json::to_string(&next) != aiden_json::to_string(&existing) {
            self.portable.save(next, &|| true)?;
        }
        if fs::symlink_metadata(self.settings.path()?).is_err() {
            self.settings.save(normalize_settings_shape(&aiden_json::json!({})), &|| true)?;
        }
        self.ensure_readme()?;
        let mut next_local = loaded.as_object().cloned().unwrap_or_default();
        for key in ["providers", "providerIdAliases", "settings", "mcpServers", "skills"] {
            next_local.remove(key);
        }
        next_local.insert("workspaces", Value::Array(Vec::new()));
        next_local.insert("seeded", false.into());
        next_local.insert("aidenDirMigratedAt", Value::Number(self.clock.now_ms() as f64));
        if !next_local.contains_key("webSearchProfileKind") {
            next_local.insert("webSearchProfileKind", "fresh".into());
        }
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
