//! `settings.json`, local `config.json`, `~/.aiden/config.json`, model cache, README seed, reload
//! watcher and profile name; documents kept as ordered maps.
//!
//! Every document is an [`aiden_json::Value`] in JavaScript key order, so keys this build does
//! not know (newer Electron fields, future nested documents) survive a Rust write byte for
//! byte. The stores carry the TS `DataStore` options exactly (storage.md 3.5); typed views and
//! the runtime settings projection belong to `aiden-settings-core`.
//!
//! - [`stores`] holds the four documents, the README seed and the startup migration (already
//!   split and fresh profiles only; anything else stays read-only for the Electron app).
//! - [`workspaces`] holds list, get, save, remove and the two D26 add flows.
//! - [`watch`] holds focus reload coalescing and the last-safe-snapshot tracker.
//! - [`profile_name`] holds profile-name normalization and the first-read default.

#![forbid(unsafe_code)]

pub mod credential_snapshot;
pub mod guards;
pub mod normalize;
pub mod portable;
pub mod profile_name;
pub(crate) mod protect;
pub mod provider_migration;
pub mod stores;
pub mod watch;
pub mod workspaces;

pub use credential_snapshot::{CredentialSnapshotError, PortableCredentialSnapshot, SnapshotListener};
pub use portable::{
    LegacyArchiveState, append_missing_by_id, append_missing_settings, ensure_complete_legacy_archive,
    is_portable_provider, is_portable_provider_list, legacy_archive_state, merge_provider_model_cache_entries,
    normalize_provider_artwork, normalize_stored_provider, retired_mcp_server_ids, without_retired_mcp_servers,
};
pub use profile_name::{
    MAX_PROFILE_NAME_LENGTH, ProfileNameError, SetProfileNameError, default_profile_name, normalize_profile_name,
    title_case_username, validate_profile_name,
};
pub use stores::{
    CONFIG_FILENAME, ConfigRoots, Migration, PORTABLE_CONFIG_MAX_BYTES, PORTABLE_README, PORTABLE_README_FILENAME,
    PROVIDER_MODEL_CACHE_FILENAME, PortableConfigStores, SETTINGS_FILENAME, SettingsWriteError, StoreHooks,
};
pub use watch::{
    AfterReload, LastSafeSnapshotReload, LastSafeSnapshotTracker, PortableConfigWatcher, SafeSnapshotTransition,
    ThrottledTrigger, TriggerAction, Unstable,
};
pub use workspaces::{
    ASSISTANT_WORKSPACE_ID, DEFAULT_WORKSPACE_ID, WorkspaceError, default_workspace, normalize_workspace,
};
