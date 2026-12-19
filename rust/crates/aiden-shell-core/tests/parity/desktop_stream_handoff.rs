//! port-of: main/services/desktop-stream-handoff.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use aiden_json::json;
use aiden_shell_core::quick_chat::HandoffQueuedMessage;
use aiden_shell_core::quick_chat_handlers::{ChatHandoffInput, DesktopHandoffTicketStore, DraftHandoffInput};

fn draft(workspace_id: &str, text: &str) -> DraftHandoffInput {
    DraftHandoffInput {
        workspace_id: workspace_id.to_owned(),
        text: text.to_owned(),
        attachments: Vec::new(),
        provider_id: None,
        model: None,
        ephemeral: false,
        on_claimed: None,
    }
}

fn chat(chat_id: &str) -> ChatHandoffInput {
    ChatHandoffInput {
        chat_id: chat_id.to_owned(),
        from_document_id: "floating-doc".to_owned(),
        draft_text: None,
        draft_attachments: None,
        queued_messages: None,
        on_claimed: None,
    }
}

/// A flag and a callback that raises it.
fn flag() -> (Arc<AtomicBool>, Box<dyn FnOnce() + Send>) {
    let raised = Arc::new(AtomicBool::new(false));
    let raise = Arc::clone(&raised);
    (raised, Box::new(move || raise.store(true, Ordering::SeqCst)))
}

/// ts: DesktopHandoffTicketStore enforces one-shot claims, TTL expiry, and queued messages
#[test]
fn desktop_handoff_ticket_store_enforces_one_shot_claims_ttl_expiry_and_queued_messages() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let now = Arc::clone(&clock);
    let mut store = DesktopHandoffTicketStore::with_clock(5_000, Box::new(move || now.load(Ordering::SeqCst)));

    let ticket_id = store.put_draft(DraftHandoffInput {
        attachments: vec![json!({ "name": "a.png" })],
        provider_id: Some("google".to_owned()),
        model: Some("gemini-4".to_owned()),
        ..draft("ws-1", "Hello from floating")
    });
    let claimed = store.claim_draft(&ticket_id).expect("the draft");
    assert_eq!(claimed.text, "Hello from floating");
    assert_eq!(claimed.attachments.len(), 1);
    assert!(store.claim_draft(&ticket_id).is_none());

    let (notified, on_claimed) = flag();
    let queued = HandoffQueuedMessage { content: "next step".to_owned(), attachments: Vec::new() };
    store.put_chat(ChatHandoffInput {
        draft_text: Some("follow-up".to_owned()),
        queued_messages: Some(vec![queued.clone()]),
        on_claimed: Some(on_claimed),
        ..chat("chat-42")
    });
    let claimed = store.claim_chat("chat-42").expect("the chat");
    assert_eq!(claimed.draft_text.as_deref(), Some("follow-up"));
    assert_eq!(claimed.queued_messages, Some(vec![queued]));
    claimed.on_claimed.expect("the claim callback")();
    assert!(notified.load(Ordering::SeqCst));
    assert!(store.claim_chat("chat-42").is_none());

    let ephemeral = store.put_draft(DraftHandoffInput { ephemeral: true, ..draft("default", "temporary draft") });
    let claimed = store.claim_draft(&ephemeral).expect("the temporary draft");
    assert!(claimed.ephemeral);
    assert_eq!(claimed.text, "temporary draft");

    // A ticket exactly as old as the limit has expired.
    let expiring = store.put_draft(draft("ws-1", "stale"));
    clock.fetch_add(5_000, Ordering::SeqCst);
    assert!(store.claim_draft(&expiring).is_none());

    // A deferred detach is cancelled by the claim, and fires when the ticket expires unclaimed.
    store.put_chat(chat("chat-defer-claim"));
    let (after_claim, on_expire) = flag();
    assert!(store.defer_detach_if_pending("chat-defer-claim", "floating-doc", on_expire));
    assert!(store.claim_chat("chat-defer-claim").is_some());
    clock.fetch_add(10_000, Ordering::SeqCst);
    assert!(store.claim_chat("chat-defer-claim").is_none());
    assert!(!after_claim.load(Ordering::SeqCst));

    store.put_chat(chat("chat-defer-expire"));
    let (expired, on_expire) = flag();
    assert!(store.defer_detach_if_pending("chat-defer-expire", "floating-doc", on_expire));
    clock.fetch_add(5_000, Ordering::SeqCst);
    assert!(store.claim_chat("chat-defer-expire").is_none());
    assert!(expired.load(Ordering::SeqCst));

    // Abandoning a handoff drops its ticket and detaches at once.
    store.put_chat(chat("chat-defer-abandon"));
    let (abandoned, on_expire) = flag();
    assert!(store.defer_detach_if_pending("chat-defer-abandon", "floating-doc", on_expire));
    assert!(store.abandon_chat("chat-defer-abandon"));
    assert!(abandoned.load(Ordering::SeqCst));
    assert!(store.claim_chat("chat-defer-abandon").is_none());
}
