//! port-of: main/services/chat-append-commit.test.ts

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_chats::append_commit::{
    APPEND_RECONCILIATION_REQUIRED, append_chat_message_with_reconciliation, is_append_reconciliation_required_error,
};
use aiden_chats::{AppendMeta, ChatStoreError, NewChat};
use aiden_json::{Value, json};

use crate::support::{Hooks, Scratch, id, messages, store_with};

/// ts: a post-install store rejection reconciles as one committed renderer send
#[test]
fn a_post_install_store_rejection_reconciles_as_one_committed_renderer_send() {
    let dir = Scratch::new("aiden-append-reconcile-");
    let syncs = Arc::new(AtomicUsize::new(0));
    let fail_at = Arc::new(AtomicUsize::new(usize::MAX));
    let counter = Arc::clone(&syncs);
    let fail = Arc::clone(&fail_at);
    let store = store_with(
        dir.path(),
        Hooks {
            sync_directory: Some(Box::new(move |_| {
                let count = counter.fetch_add(1, Ordering::SeqCst) + 1;
                if count == fail.load(Ordering::SeqCst) {
                    Err(io::Error::other("injected post-rename directory sync failure"))
                } else {
                    Ok(())
                }
            })),
            ..Default::default()
        },
    );
    let chat = store.create(NewChat { title: Some("Reconcile append".into()), ..Default::default() }).unwrap();
    let chat_id = id(&chat);
    let message_id = "main-minted-message";

    fail_at.store(syncs.load(Ordering::SeqCst) + 2, Ordering::SeqCst);
    let recovered = append_chat_message_with_reconciliation(
        message_id,
        || {
            store.append_message(
                &chat_id,
                &json!({
                    "id": message_id,
                    "role": "user",
                    "content": "send exactly once",
                    "skill": { "version": 1, "name": "Review", "source": "global" },
                }),
                AppendMeta::default(),
            )
        },
        || store.get(&chat_id),
    )
    .unwrap();

    assert_eq!(
        messages(&recovered).iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect::<Vec<_>>(),
        [message_id]
    );
    assert_eq!(
        messages(&recovered)[0].get("skill").and_then(|s| s.get("name")).and_then(Value::as_str),
        Some("Review")
    );
    assert_eq!(messages(&store.get(&chat_id).unwrap().unwrap()).len(), 1);
}

/// ts: definitely absent and indeterminate appends remain distinct
#[test]
fn definitely_absent_and_indeterminate_appends_remain_distinct() {
    let original_message = "append failed before install";
    let absent = append_chat_message_with_reconciliation(
        "not-installed",
        || Err(ChatStoreError::Refused(original_message.to_owned())),
        || Ok(None),
    )
    .unwrap_err();
    assert_eq!(absent.to_string(), original_message);
    assert!(!is_append_reconciliation_required_error(&absent));

    let indeterminate = append_chat_message_with_reconciliation(
        "unknown",
        || Err(ChatStoreError::Refused(original_message.to_owned())),
        || Err(ChatStoreError::Refused("disk unavailable".to_owned())),
    )
    .unwrap_err();
    assert!(is_append_reconciliation_required_error(&indeterminate));
    assert!(indeterminate.to_string().contains(APPEND_RECONCILIATION_REQUIRED));
}
