//! port-of: main/handlers/peer-intents.test.ts

use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::json;
use aiden_peer::{BoundIntent, PeerIdentityLookup, PeerIntentHandlers, PeerIntentStorage, PeerIntentStore};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

struct MemIntentStorage(Mutex<Vec<BoundIntent>>);

#[async_trait]
impl PeerIntentStorage for MemIntentStorage {
    async fn load(&self) -> Result<Vec<BoundIntent>, String> {
        Ok(self.0.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }
    async fn save(&self, value: Vec<BoundIntent>) -> Result<(), String> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = value;
        Ok(())
    }
}

struct FixedIdentity;
#[async_trait]
impl PeerIdentityLookup for FixedIdentity {
    async fn identity(&self, _: &str) -> Result<Option<String>, String> {
        Ok(Some("device".to_owned()))
    }
}

/// ts: saved-request IPC rejects inactive senders and recovers only the requested host/chat
#[tokio::test]
async fn saved_request_ipc_rejects_inactive_senders_and_recovers_only_the_requested_host_chat() {
    let store =
        Arc::new(PeerIntentStore::new(Arc::new(MemIntentStorage(Mutex::new(Vec::new()))), Arc::new(FixedIdentity)));
    let s_c = Arc::clone(&store);
    let handlers = PeerIntentHandlers::new(Arc::new(move || Arc::clone(&s_c)));
    let now_ms = super::support::now_ms();
    let saved = json!({
        "hostId": "host_1",
        "chatId": "chat_1",
        "idempotencyKey": "request_123",
        "createdAt": now_ms,
        "request": { "kind": "send", "input": { "text": "Saved before network", "idempotencyKey": "request_123" } },
    });
    assert!(handlers.put(false, &saved).await.unwrap_err().contains("Inactive"));
    handlers.put(true, &saved).await.unwrap();
    assert_eq!(handlers.list(true, "host_2", "chat_1").await.unwrap().len(), 0);
    assert_eq!(handlers.list(true, "host_1", "chat_1").await.unwrap().len(), 1);
    handlers.remove(true, "host_1", "chat_1", "request_123").await.unwrap();
    assert_eq!(handlers.list(true, "host_1", "chat_1").await.unwrap().len(), 0);
}
