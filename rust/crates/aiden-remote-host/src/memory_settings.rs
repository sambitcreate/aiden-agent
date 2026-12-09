//! `main/services/aiden-remote-memory-settings.ts`: the global Memory switch a paired device
//! reads (`GET /memory/settings`) and flips (`PATCH /memory/settings`) through a revision-checked,
//! foreground-confirmed mutation. Updates are serialized so the revision check and the write are
//! one step, and controls are invalidated only after the write persisted.

use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_remote_proto::ErrorCode;
use sha2::Digest as _;

use crate::error::{HostError, HostResult, ServiceError};
use crate::util::BoxFut;

/// The settings document the switch lives in (`settings.json`).
pub trait MemorySettingsStore: Send + Sync {
    /// `getSettings()`: the current `AppSettings`.
    fn get_settings(&self) -> BoxFut<'_, HostResult<Value>>;
    /// `setSettings({ memoryEnabled })`: the saved `AppSettings`.
    fn set_memory_enabled(&self, enabled: bool) -> BoxFut<'_, HostResult<Value>>;
}

/// The router's view of the service (`dependencies.memorySettings`).
pub trait MemorySettingsPort: Send + Sync {
    /// `get()`: `{ enabled, revision }`.
    fn get(&self) -> BoxFut<'_, HostResult<Value>>;
    /// `update(expectedRevision, input)`.
    fn update<'a>(&'a self, expected_revision: &'a str, input: &'a Value) -> BoxFut<'a, HostResult<Value>>;
}

/// `revision(enabled)`: `rev_` + base64url(sha256(JSON.stringify({ enabled }))).
fn revision(enabled: bool) -> String {
    let digest = sha2::Sha256::digest(format!("{{\"enabled\":{enabled}}}").as_bytes());
    format!("rev_{}", crate::util::b64url(&digest))
}

fn enabled(settings: &Value) -> bool {
    settings.get("memoryEnabled").and_then(Value::as_bool) != Some(false)
}

/// `project(settings)`.
fn project(settings: &Value) -> Value {
    let enabled = enabled(settings);
    let mut out = Object::new();
    out.insert("enabled", Value::Bool(enabled));
    out.insert("revision", Value::from(revision(enabled)));
    Value::Object(out)
}

/// `AidenRemoteMemorySettingsService`.
pub struct MemorySettingsService {
    store: Arc<dyn MemorySettingsStore>,
    on_changed: Arc<dyn Fn() + Send + Sync>,
    mutation: tokio::sync::Mutex<()>,
}

impl MemorySettingsService {
    /// Over `store`; `on_changed` runs after a write persisted (the app-controls invalidation).
    pub fn new(store: Arc<dyn MemorySettingsStore>, on_changed: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { store, on_changed, mutation: tokio::sync::Mutex::new(()) }
    }

    /// `get()`.
    pub async fn get(&self) -> HostResult<Value> {
        Ok(project(&self.store.get_settings().await?))
    }

    /// `update(expectedRevision, input)`.
    pub async fn update(&self, expected_revision: &str, input: &Value) -> HostResult<Value> {
        let _serialized = self.mutation.lock().await;
        let current = project(&self.store.get_settings().await?);
        let current_revision = current.get("revision").and_then(Value::as_str).unwrap_or_default().to_owned();
        if expected_revision != current_revision {
            return Err(HostError::Service(
                ServiceError::new(
                    ErrorCode::RevisionConflict,
                    "Memory settings changed. Refresh them before trying again.",
                    409,
                )
                .detail("currentRevision", current_revision),
            ));
        }
        let record = input.as_object().filter(|record| {
            record.len() == 2
                && record.get("confirmedForeground").and_then(Value::as_bool) == Some(true)
                && record.get("enabled").is_some_and(|value| value.as_bool().is_some())
        });
        let Some(record) = record else {
            return Err(HostError::service(
                ErrorCode::PermissionConfirmationRequired,
                "Memory settings require an explicit foreground confirmation.",
                409,
            ));
        };
        let wanted = record.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let saved = self.store.set_memory_enabled(wanted).await?;
        (self.on_changed)();
        Ok(project(&saved))
    }
}

impl MemorySettingsPort for MemorySettingsService {
    fn get(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(MemorySettingsService::get(self))
    }

    fn update<'a>(&'a self, expected_revision: &'a str, input: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(MemorySettingsService::update(self, expected_revision, input))
    }
}
