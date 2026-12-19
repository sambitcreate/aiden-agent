//! port-of: main/services/provider-auth-owner.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_providers::auth_flow::{AuthOwner, AuthRequestError};
use aiden_providers::window_owner::{WindowDocument, WindowDocumentOwner, WindowDocuments};

type Sent = Arc<Mutex<Vec<(String, Value)>>>;

fn document(id: &str) -> (WindowDocument, Sent) {
    let sent = Sent::default();
    let log = sent.clone();
    let deliver = Arc::new(move |channel: &str, payload: Value| {
        log.lock().unwrap().push((channel.to_owned(), payload));
    });
    (WindowDocument { id: id.to_owned(), deliver }, sent)
}

fn window() -> (WindowDocuments, WindowDocumentOwner, Sent) {
    let (shown, sent) = document("document");
    let window = WindowDocuments::new(1, shown);
    let owner = window.auth_owner(Some("document")).unwrap();
    (window, owner, sent)
}

fn counter(owner: &WindowDocumentOwner) -> (Arc<AtomicUsize>, Box<dyn FnOnce() + Send>) {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let remove = owner.on_invalidated(Box::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
    }));
    (count, remove)
}

fn assert_revoked(owner: &WindowDocumentOwner) {
    assert!(owner.is_destroyed());
    assert!(owner.send("providers:auth:prompt", json!({})).unwrap_err().contains("no longer active"));
}

/// ts: binds notifications to the exact invoking frame, not the mutable WebContents target
#[test]
fn binds_notifications_to_the_exact_invoking_view() {
    let (original, original_sent) = document("old-document");
    let window = WindowDocuments::new(1, original);
    let owner = window.auth_owner(Some("old-document")).unwrap();

    owner.send("providers:auth:prompt", json!({ "promptId": "one" })).unwrap();
    assert_eq!(*original_sent.lock().unwrap(), [("providers:auth:prompt".to_owned(), json!({ "promptId": "one" }))]);

    let (replacement, replacement_sent) = document("new-document");
    window.replace(replacement);
    assert_revoked(&owner);
    assert!(replacement_sent.lock().unwrap().is_empty());
}

/// ts: rejects a start IPC queued from a document that navigation already replaced
#[test]
fn rejects_a_start_from_a_view_already_replaced() {
    let window = WindowDocuments::new(1, document("old-document").0);
    window.replace(document("new-document").0);
    let refusal =
        AuthRequestError("Provider authentication must start from the active application document.".to_owned());
    assert_eq!(window.auth_owner(Some("old-document")).unwrap_err(), refusal);
    assert_eq!(window.auth_owner(None).unwrap_err(), refusal);
}

/// ts: remembers committed navigation without requiring an invalidation subscriber
#[test]
fn remembers_a_replaced_view_without_a_subscriber() {
    let (window, owner, _) = window();
    // The same id again: a reload is still another view.
    window.replace(document("document").0);
    assert_revoked(&owner);
}

/// ts: keeps auth alive for prevented provisional links and invalidates committed navigation
#[test]
fn opening_a_link_keeps_auth_alive_and_a_replaced_view_ends_it_once() {
    let (window, owner, sent) = window();
    let (invalidations, remove) = counter(&owner);

    // The sign-in page opens in the browser; the window keeps its view and still receives.
    owner.send("providers:auth:event", json!({ "type": "auth_url", "url": "https://auth.openai.com/" })).unwrap();
    assert_eq!(sent.lock().unwrap().len(), 1);
    assert_eq!(invalidations.load(Ordering::SeqCst), 0);
    assert!(!owner.is_destroyed());

    window.replace(document("document").0);
    assert_eq!(invalidations.load(Ordering::SeqCst), 1);
    assert_revoked(&owner);

    window.replace(document("document").0);
    window.close();
    assert_eq!(invalidations.load(Ordering::SeqCst), 1);
    remove();
}

/// ts: delayed subagent delivery cannot cross a committed same-frame navigation
#[test]
fn delayed_delivery_cannot_cross_a_replaced_view() {
    let (window, owner, sent) = window();
    let (_, remove) = counter(&owner);
    let (release, persisted) = std::sync::mpsc::channel::<()>();
    let late = owner.clone();
    let delivery = std::thread::spawn(move || {
        persisted.recv().unwrap();
        late.send("chat:subagents", json!({ "streamId": "generation-one" }))
    });

    window.replace(document("document").0);
    release.send(()).unwrap();

    assert!(delivery.join().unwrap().unwrap_err().contains("no longer active"));
    assert!(sent.lock().unwrap().is_empty());
    remove();
}

/// ts: renderer process loss invalidates the captured document once
#[test]
fn losing_the_window_invalidates_the_view_once() {
    let (window, owner, _) = window();
    let (invalidations, remove) = counter(&owner);
    window.close();
    window.close();
    assert_eq!(invalidations.load(Ordering::SeqCst), 1);
    assert_revoked(&owner);
    remove();
}

/// ts: one throwing document invalidation cannot starve later revocation callbacks
#[test]
fn one_failing_listener_cannot_starve_the_others() {
    let (window, first, _) = window();
    let second = window.auth_owner(Some("document")).unwrap();
    let _keep = first.on_invalidated(Box::new(|| panic!("simulated terminal teardown failure")));
    let (later, _remove) = counter(&second);

    window.replace(document("document").0);
    window.close();

    assert_eq!(later.load(Ordering::SeqCst), 1);
    assert!(first.is_destroyed());
    assert!(second.is_destroyed());
}

/// A listener removed in time, and one added too late.
#[test]
fn a_removed_listener_is_not_called_and_a_late_one_is_called_at_once() {
    let (window, owner, _) = window();
    let (removed, remove) = counter(&owner);
    remove();
    window.close();
    assert_eq!(removed.load(Ordering::SeqCst), 0);
    let (late, _) = counter(&owner);
    assert_eq!(late.load(Ordering::SeqCst), 1);
}
