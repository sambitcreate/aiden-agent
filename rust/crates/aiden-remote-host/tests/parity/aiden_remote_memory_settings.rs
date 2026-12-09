//! port-of: main/services/aiden-remote-memory-settings.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "the parity harness fails loudly")]

use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::HostResult;
use aiden_remote_host::memory_settings::{MemorySettingsService, MemorySettingsStore};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use tokio::sync::Notify;

/// The settings document plus the optional hooks the TS fixtures inject into `setSettings`.
#[derive(Default)]
struct Store {
    settings: Mutex<Value>,
    writes: Mutex<usize>,
    fail_write: Mutex<bool>,
    /// Holds the first write until released (`firstWriteReleased`).
    hold_first: Option<(Arc<Notify>, Arc<Notify>)>,
}

impl Store {
    fn with(settings: Value) -> Self {
        Self { settings: Mutex::new(settings), ..Self::default() }
    }
}

impl MemorySettingsStore for Store {
    fn get_settings(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move { Ok(self.settings.lock().unwrap().clone()) })
    }

    fn set_memory_enabled(&self, enabled: bool) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move {
            if *self.fail_write.lock().unwrap() {
                return Err(aiden_remote_host::HostError::msg("Disk unavailable"));
            }
            let write = {
                let mut writes = self.writes.lock().unwrap();
                *writes += 1;
                *writes
            };
            if write == 1
                && let Some((started, released)) = &self.hold_first
            {
                started.notify_one();
                released.notified().await;
            }
            let mut settings = self.settings.lock().unwrap();
            if let Some(object) = settings.as_object_mut() {
                object.insert("memoryEnabled", Value::Bool(enabled));
            }
            Ok(settings.clone())
        })
    }
}

fn service(store: Arc<Store>) -> MemorySettingsService {
    MemorySettingsService::new(store, Arc::new(|| {}))
}

fn revision(value: &Value) -> String {
    value.get("revision").and_then(Value::as_str).unwrap().to_owned()
}

fn enabled(value: &Value) -> bool {
    value.get("enabled").and_then(Value::as_bool).unwrap()
}

/// ts: global memory defaults on and updates through a revision-checked foreground mutation
#[tokio::test]
async fn global_memory_defaults_on_and_updates_through_a_revision_checked_foreground_mutation() {
    let service = service(Arc::new(Store::with(json!({}))));
    let current = service.get().await.unwrap();
    assert!(enabled(&current));
    let current_revision = revision(&current);
    let body = current_revision.strip_prefix("rev_").expect("rev_ prefix");
    assert_eq!(body.len(), 43);
    assert!(body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    let saved =
        service.update(&current_revision, &json!({"enabled": false, "confirmedForeground": true})).await.unwrap();
    assert!(!enabled(&saved));
    assert_ne!(revision(&saved), current_revision);
}

/// ts: global memory rejects stale revisions and non-foreground payloads
#[tokio::test]
async fn global_memory_rejects_stale_revisions_and_non_foreground_payloads() {
    let service = service(Arc::new(Store::with(json!({"memoryEnabled": false}))));
    let stale = service.update("rev_stale", &json!({"enabled": true, "confirmedForeground": true})).await.unwrap_err();
    assert_eq!(stale.code(), Some(ErrorCode::RevisionConflict));
    let current = service.get().await.unwrap();
    let unconfirmed = service.update(&revision(&current), &json!({"enabled": true})).await.unwrap_err();
    assert_eq!(unconfirmed.code(), Some(ErrorCode::PermissionConfirmationRequired));
}

/// ts: concurrent updates serialize the revision check with the write
#[tokio::test]
async fn concurrent_updates_serialize_the_revision_check_with_the_write() {
    let started = Arc::new(Notify::new());
    let released = Arc::new(Notify::new());
    let store = Arc::new(Store {
        settings: Mutex::new(json!({})),
        hold_first: Some((Arc::clone(&started), Arc::clone(&released))),
        ..Store::default()
    });
    let service = Arc::new(service(Arc::clone(&store)));
    let current = revision(&service.get().await.unwrap());
    let first = tokio::spawn({
        let service = Arc::clone(&service);
        let current = current.clone();
        async move { service.update(&current, &json!({"enabled": false, "confirmedForeground": true})).await }
    });
    started.notified().await;
    let second = tokio::spawn({
        let service = Arc::clone(&service);
        async move { service.update(&current, &json!({"enabled": false, "confirmedForeground": true})).await }
    });
    tokio::task::yield_now().await;
    released.notify_one();
    assert!(!enabled(&first.await.unwrap().unwrap()));
    let conflict = second.await.unwrap().unwrap_err();
    assert_eq!(conflict.code(), Some(ErrorCode::RevisionConflict));
    assert_eq!(*store.writes.lock().unwrap(), 1);
}

/// ts: remote Memory updates invalidate controls only after persistence succeeds
#[tokio::test]
async fn remote_memory_updates_invalidate_controls_only_after_persistence_succeeds() {
    let store = Arc::new(Store::with(json!({"memoryEnabled": true})));
    *store.fail_write.lock().unwrap() = true;
    let published: Arc<Mutex<Vec<bool>>> = Arc::default();
    let service = MemorySettingsService::new(Arc::clone(&store) as Arc<dyn MemorySettingsStore>, {
        let store = Arc::clone(&store);
        let published = Arc::clone(&published);
        Arc::new(move || {
            let enabled = store.settings.lock().unwrap().get("memoryEnabled").and_then(Value::as_bool) != Some(false);
            published.lock().unwrap().push(enabled);
        })
    });
    let current = revision(&service.get().await.unwrap());
    let failed = service.update(&current, &json!({"enabled": false, "confirmedForeground": true})).await.unwrap_err();
    assert!(failed.to_string().contains("Disk unavailable"));
    assert!(published.lock().unwrap().is_empty());
    *store.fail_write.lock().unwrap() = false;
    service.update(&current, &json!({"enabled": false, "confirmedForeground": true})).await.unwrap();
    assert_eq!(*published.lock().unwrap(), vec![false]);
}
