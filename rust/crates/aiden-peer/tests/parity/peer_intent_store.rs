//! port-of: main/services/peer-intent-store.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::json;
use aiden_peer::{BoundIntent, PeerIdentityLookup, PeerIntentStorage, PeerIntentStore};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

fn now_ms() -> i64 {
    super::support::now_ms()
}

struct MemStorage {
    rows: Mutex<Vec<BoundIntent>>,
    fail: AtomicBool,
}

impl MemStorage {
    fn new() -> Arc<Self> {
        Arc::new(Self { rows: Mutex::new(Vec::new()), fail: AtomicBool::new(false) })
    }

    fn len(&self) -> usize {
        self.rows.lock().unwrap_or_else(PoisonError::into_inner).len()
    }
}

#[async_trait]
impl PeerIntentStorage for MemStorage {
    async fn load(&self) -> Result<Vec<BoundIntent>, String> {
        Ok(self.rows.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }

    async fn save(&self, rows: Vec<BoundIntent>) -> Result<(), String> {
        if self.fail.load(Ordering::SeqCst) {
            return Err("Disk full".to_owned());
        }
        *self.rows.lock().unwrap_or_else(PoisonError::into_inner) = rows;
        Ok(())
    }
}

struct DynamicIdentity(Mutex<Option<String>>);

impl DynamicIdentity {
    fn new(id: Option<&str>) -> Arc<Self> {
        Arc::new(Self(Mutex::new(id.map(str::to_owned))))
    }

    fn set(&self, id: Option<&str>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = id.map(str::to_owned);
    }
}

#[async_trait]
impl PeerIdentityLookup for DynamicIdentity {
    async fn identity(&self, _host_id: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }
}

fn base_intent(chat_id: &str, created_at: i64) -> aiden_json::Value {
    json!({
        "hostId": "host_1",
        "chatId": chat_id,
        "idempotencyKey": "request_123",
        "createdAt": created_at,
        "request": {
            "kind": "send",
            "input": { "text": "Hello", "idempotencyKey": "request_123" }
        }
    })
}

/// ts: saved requests isolate chats and pairings and refuse mutation of an existing attempt
#[tokio::test]
async fn saved_requests_isolate_chats_and_pairings_and_refuse_mutation_of_an_existing_attempt() {
    let storage = MemStorage::new();
    let identity = DynamicIdentity::new(Some("device_1"));
    let store = PeerIntentStore::new(storage.clone(), identity.clone());

    let intent = base_intent("chat_1", 1_800_000_000_000);
    store.put(&intent).await.unwrap();
    let list = store.list("host_1", "chat_1").await.unwrap();
    assert_eq!(
        list.first().and_then(|v| v.get("request")).and_then(|r| r.get("kind")).and_then(aiden_json::Value::as_str),
        Some("send")
    );
    assert_eq!(store.list("host_1", "chat_2").await.unwrap(), vec![]);

    let err = store.put(&base_intent("chat_1", 1_800_000_000_001)).await.unwrap_err();
    assert!(err.contains("cannot be changed"), "got: {err}");

    identity.set(Some("device_2"));
    assert_eq!(store.list("host_1", "chat_1").await.unwrap(), vec![]);
    assert_eq!(storage.len(), 0);

    identity.set(None);
    let err = store.put(&intent).await.unwrap_err();
    assert!(err.contains("Pair this computer"), "got: {err}");
}

/// ts: concurrent saves preserve both attempts and a failed write preserves prior recovery state
#[tokio::test]
async fn concurrent_saves_preserve_both_attempts_and_a_failed_write_preserves_prior_recovery_state() {
    let storage = MemStorage::new();
    let identity = DynamicIdentity::new(Some("device_1"));
    let store = PeerIntentStore::new(storage.clone(), identity);

    let i1 = base_intent("chat_1", 1_800_000_000_000);
    let i2 = base_intent("chat_2", 1_800_000_000_000);
    let (r1, r2) = tokio::join!(store.put(&i1), store.put(&i2));
    r1.unwrap();
    r2.unwrap();
    assert_eq!(storage.len(), 2);

    storage.fail.store(true, Ordering::SeqCst);
    let err = store.remove("host_1", "chat_1", "request_123").await.unwrap_err();
    assert!(err.contains("Disk full"), "got: {err}");
    assert_eq!(store.list("host_1", "chat_1").await.unwrap().len(), 1);
}

/// ts: network admission binds the exact saved request and rejects altered text or target
#[tokio::test]
async fn network_admission_binds_the_exact_saved_request_and_rejects_altered_text_or_target() {
    let storage = MemStorage::new();
    let identity = DynamicIdentity::new(Some("device_1"));
    let store = PeerIntentStore::new(storage, identity);

    let saved = base_intent("chat_1", now_ms());
    store.put(&saved).await.unwrap();
    assert_eq!(
        store
            .admission_identity(
                "host_1",
                &json!({
                    "operation": "send",
                    "resourceId": "chat_1",
                    "body": { "text": "Hello" },
                    "idempotencyKey": "request_123"
                })
            )
            .await
            .unwrap(),
        "device_1"
    );
    let err = store
        .admission_identity(
            "host_1",
            &json!({
                "operation": "send",
                "resourceId": "chat_1",
                "body": { "text": "A different message" },
                "idempotencyKey": "request_123"
            }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("cannot be changed"), "got: {err}");
    let err = store
        .admission_identity(
            "host_1",
            &json!({
                "operation": "send",
                "resourceId": "chat_2",
                "body": { "text": "Hello" },
                "idempotencyKey": "request_123"
            }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("cannot be changed"), "got: {err}");
    assert_eq!(
        store.list("host_1", "chat_1").await.unwrap().len(),
        1,
        "failed admission preserves the original uncertainty"
    );
}

/// ts: a saved send that picked a model and effort is admitted only with that same turn body
#[tokio::test]
async fn a_saved_send_that_picked_a_model_and_effort_is_admitted_only_with_that_same_turn_body() {
    let storage = MemStorage::new();
    let identity = DynamicIdentity::new(Some("device_1"));
    let store = PeerIntentStore::new(storage, identity);

    let saved = json!({
        "hostId": "host_1",
        "chatId": "chat_1",
        "idempotencyKey": "request_123",
        "createdAt": now_ms(),
        "request": {
            "kind": "send",
            "input": {
                "text": "Hello",
                "idempotencyKey": "request_123",
                "model": { "providerId": "acme", "modelId": "deep" },
                "thinkingLevel": "high"
            }
        }
    });
    store.put(&saved).await.unwrap();

    let body = json!({
        "text": "Hello",
        "providerId": "acme",
        "modelId": "deep",
        "thinkingLevel": "high"
    });
    assert_eq!(
        store
            .admission_identity(
                "host_1",
                &json!({
                    "operation": "send",
                    "resourceId": "chat_1",
                    "body": body,
                    "idempotencyKey": "request_123"
                })
            )
            .await
            .unwrap(),
        "device_1"
    );
    let err = store
        .admission_identity(
            "host_1",
            &json!({
                "operation": "send",
                "resourceId": "chat_1",
                "body": { "text": "Hello" },
                "idempotencyKey": "request_123"
            }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("cannot be changed"), "got: {err}");
}
