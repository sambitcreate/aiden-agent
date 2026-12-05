//! Production storage for `aiden-remote-v1.json` on the shared `DataStore`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_fs::store::{DataStore, DataStoreOptions};
use aiden_json::Value;

use super::document::{StateDocument, parse_state_document};
use super::registry::StateStorage;
use crate::error::{HostError, HostResult};
use crate::util::BoxFut;

/// `AIDEN_REMOTE_STATE_FILE`.
pub const STATE_FILE: &str = "aiden-remote-v1.json";
/// `AIDEN_REMOTE_STATE_MAX_BYTES`.
pub const STATE_MAX_BYTES: u64 = 512 * 1_024;

/// `DataStore`-backed state storage: seeds a default document, migrates legacy labels with the
/// computer's name, and reports when the file on disk lacks current keys.
pub struct DataStoreStateStorage {
    store: DataStore<Value>,
}

impl DataStoreStateStorage {
    /// Storage for `filename` under `root`. `default` seeds a missing file; `legacy_display_name`
    /// labels a legacy document that has none.
    pub fn new(
        root: impl Into<PathBuf>,
        filename: &str,
        default: &StateDocument,
        legacy_display_name: &str,
        max_bytes: Option<u64>,
    ) -> Self {
        let legacy = legacy_display_name.to_owned();
        let safe_legacy = legacy.clone();
        let options = DataStoreOptions::<Value> {
            max_bytes,
            file_mode: Some(0o600),
            // A document this build cannot parse loads as corrupt and stays write-protected.
            try_normalize: Some(Arc::new(move |value: &Value| {
                parse_state_document(value, Some(&legacy))
                    .map(|document| document.to_value())
                    .map_err(|e| aiden_fs::StoreError::other(e.to_string()))
            })),
            is_safe: Some(Arc::new(move |value: &Value| parse_state_document(value, Some(&safe_legacy)).is_ok())),
            reject_corrupt_write: true,
            reject_unsafe_write: true,
            ..DataStoreOptions::default()
        };
        Self { store: DataStore::at(filename, default.to_value(), root, options) }
    }

    /// The production `aiden-remote-v1.json` store (512 KiB, mode 0600).
    pub fn production(user_data: &Path, default: &StateDocument, computer_name: &str) -> Self {
        Self::new(user_data, STATE_FILE, default, computer_name, Some(STATE_MAX_BYTES))
    }
}

fn store_error(error: &aiden_fs::error::StoreError) -> HostError {
    HostError::msg(error.to_string())
}

impl StateStorage for DataStoreStateStorage {
    fn load(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move { self.store.load().map_err(|e| store_error(&e)) })
    }

    fn save(&self, document: Value) -> BoxFut<'_, HostResult<()>> {
        Box::pin(async move { self.store.save(document, &|| true).map_err(|e| store_error(&e)) })
    }

    fn needs_save_after_load(&self) -> Option<BoxFut<'_, HostResult<bool>>> {
        Some(Box::pin(async move {
            let Some(contents) = self.store.loaded_disk_contents().map_err(|e| store_error(&e))? else {
                return Ok(true);
            };
            let raw = std::str::from_utf8(&contents).ok().and_then(|text| aiden_json::parse(text).ok());
            Ok(raw
                .as_ref()
                .and_then(Value::as_object)
                .is_none_or(|r| !r.contains_key("displayName") || !r.contains_key("lanPortCommitted")))
        }))
    }
}

/// `shouldRestoreAidenRemoteAtStartup(userDataPath)`.
pub fn should_restore_at_startup(user_data: &Path) -> bool {
    let path = user_data.join(STATE_FILE);
    let bytes = match aiden_fs::read::read_regular_file(&path, Some(STATE_MAX_BYTES), None) {
        Ok(bytes) => bytes,
        Err(error) => return !error.is_not_found(),
    };
    let Some(raw) = std::str::from_utf8(&bytes).ok().and_then(|text| aiden_json::parse(text).ok()) else {
        return true;
    };
    let Some(record) = raw.as_object() else { return true };
    let pristine = record.get("version").and_then(Value::as_f64) == Some(1.0)
        && record.get("enabled").and_then(Value::as_bool) == Some(false)
        && record.get("displayName").and_then(Value::as_str).is_some()
        && record.get("lanPortCommitted").and_then(Value::as_bool).is_some()
        && !record.contains_key("tailscalePendingOutcome")
        && record.get("devices").and_then(Value::as_array).is_some_and(Vec::is_empty);
    if pristine {
        let mcp_enabled = record.get("mcpServer").and_then(|m| m.get("enabled")).and_then(Value::as_bool) == Some(true);
        if !mcp_enabled {
            return false;
        }
    }
    true
}
