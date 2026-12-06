//! port-of: main/services/chat-generation-owner.test.ts

use std::sync::Mutex;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use aiden_chat_orchestration::owner::{RemoteSendError, create_remote_chat_generation_owner};
use aiden_json::{Value, json};

/// ts: remote generation ownership survives delivery disconnects until explicit invalidation
#[test]
fn remote_generation_ownership_survives_delivery_disconnects_until_explicit_invalidation() {
    let delivered: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let transport_available = Arc::new(AtomicBool::new(true));

    let delivered_ref = Arc::clone(&delivered);
    let available_ref = Arc::clone(&transport_available);
    let remote =
        create_remote_chat_generation_owner("paired-device-secret-shaped-id", "stream-1", move |channel, payload| {
            if !available_ref.load(Ordering::SeqCst) {
                return Err("subscriber disconnected".to_owned());
            }
            delivered_ref.lock().unwrap().push((channel.to_owned(), payload.clone()));
            Ok(())
        })
        .unwrap();

    assert_eq!(remote.owner.id(), 0);
    assert!(!remote.owner.document_id().contains("paired-device-secret-shaped-id"));
    remote.owner.send("chat:delta", &json!({ "delta": "hello" })).unwrap();
    assert_eq!(*delivered.lock().unwrap(), vec![("chat:delta".to_owned(), json!({ "delta": "hello" }))]);

    transport_available.store(false, Ordering::SeqCst);
    let err = remote.owner.send("chat:delta", &json!({ "delta": "offline" })).unwrap_err();
    assert!(matches!(err, RemoteSendError::Publish(_)));
    assert!(err.to_string().contains("disconnected"));
    assert!(!remote.owner.is_destroyed());

    let invalidations = Arc::new(AtomicUsize::new(0));
    let invalidations_ref = Arc::clone(&invalidations);
    let remove = remote.owner.on_invalidated(move || {
        invalidations_ref.fetch_add(1, Ordering::SeqCst);
    });
    remote.invalidate();
    remote.invalidate();
    remove();
    assert_eq!(invalidations.load(Ordering::SeqCst), 1);
    assert!(remote.owner.is_destroyed());
    let err = remote.owner.send("chat:done", &json!({ "streamId": "stream-1" })).unwrap_err();
    assert_eq!(err, RemoteSendError::Inactive);
    assert!(err.to_string().contains("no longer active"));
}

/// ts: remote generation owners reject unbounded identities
#[test]
fn remote_generation_owners_reject_unbounded_identities() {
    let err = create_remote_chat_generation_owner("", "stream", |_, _| Ok(())).unwrap_err();
    assert!(err.to_string().contains("device identity"));

    let long_stream = "s".repeat(129);
    let err = create_remote_chat_generation_owner("device", &long_stream, |_, _| Ok(())).unwrap_err();
    assert!(err.to_string().contains("stream identity"));
}
