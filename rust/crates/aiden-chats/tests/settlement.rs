//! Behavioral tests for B-35 constant-size delta settlement & coalesced `index.json` writes
//! (`main/services/chat-store-core.test.ts`, `main/services/visible-chat-projection.test.ts`,
//! `renderer/lib/chat-settlement.test.ts`, origin/main `#1165`).
//!
//! port-of: renderer/lib/chat-settlement.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};
use aiden_chats::{
    ChatSettlementHead, ChatSettlementMerge, ChatSettlementRejection, ChatTurnSettlement, TriageTimer,
    apply_chat_turn_settlement, chat_meta_for_renderer, chat_turn_settlement_for_renderer, message_for_renderer,
};
use aiden_json::{Object, Value, json};

#[derive(Default)]
struct ManualTimer {
    next: AtomicU64,
    pending: Mutex<HashMap<u64, Arc<dyn Fn() + Send + Sync>>>,
}

impl ManualTimer {
    fn fire_all(&self) -> usize {
        let callbacks: Vec<_> = {
            let mut map = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            map.drain().map(|(_, cb)| cb).collect()
        };
        let count = callbacks.len();
        for cb in callbacks {
            cb();
        }
        count
    }

    fn pending_len(&self) -> usize {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).len()
    }
}

impl TriageTimer for ManualTimer {
    fn set(&self, callback: Arc<dyn Fn() + Send + Sync>, _ms: u64) -> u64 {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).insert(id, callback);
        id
    }

    fn clear(&self, handle: u64) {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&handle);
    }
}

fn obj(v: Value) -> Object {
    match v {
        Value::Object(o) => o,
        other => panic!("expected object, got {other:?}"),
    }
}

#[test]
fn visible_projection_builds_constant_size_settlement_without_private_pi_or_image_bytes() {
    let assistant = obj(json!({
        "id": "m2",
        "role": "assistant",
        "content": "Here is the chart.",
        "createdAt": 2000.0,
        "pi": { "raw": "secret-provider-state" },
        "attachments": [{
            "id": "att_1",
            "name": "chart.png",
            "mimeType": "image/png",
            "kind": "image",
            "size": 12,
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "data": "iVBORw0KGgo="
        }]
    }));
    let chat = obj(json!({
        "id": "chat_1",
        "title": "Charts",
        "workspaceId": "ws_1",
        "providerId": "anthropic",
        "model": "claude-sonnet",
        "summaryRevision": "rev_0000000000000000000000000000000000000000002",
        "createdAt": 1000.0,
        "updatedAt": 2000.0,
        "messages": [
            { "id": "m1", "role": "user", "content": "Show chart", "createdAt": 1000.0 },
            Value::Object(assistant.clone()),
        ]
    }));

    let single = message_for_renderer("chat_1", &assistant);
    assert!(single.get("pi").is_none(), "private pi protocol must be stripped");
    let att = single.get("attachments").and_then(Value::as_array).unwrap()[0].as_object().unwrap();
    assert!(att.get("data").is_none(), "inline image bytes must be stripped");
    assert!(att.get("url").and_then(Value::as_str).unwrap().starts_with("aiden-attachment://image/chat_1/"));

    let meta = chat_meta_for_renderer(&chat);
    assert_eq!(meta.get("lastAssistantMessageId").and_then(Value::as_str), Some("m2"));
    assert_eq!(meta.get("lastAssistantSequence").and_then(Value::as_f64), Some(1.0));
    assert_eq!(meta.get("lastAssistantAt").and_then(Value::as_f64), Some(2000.0));
    assert!(meta.get("lastAssistantFailed").is_none());

    let settlement = chat_turn_settlement_for_renderer(
        &chat,
        Some(&assistant),
        Some("rev_0000000000000000000000000000000000000000001"),
    );
    assert_eq!(settlement.chat_id, "chat_1");
    assert_eq!(settlement.summary_revision.as_deref(), Some("rev_0000000000000000000000000000000000000000002"));
    assert_eq!(
        settlement.previous_summary_revision.as_deref(),
        Some("rev_0000000000000000000000000000000000000000001")
    );
    assert_eq!(settlement.message_count, 2);
    assert!(settlement.message.as_ref().unwrap().get("pi").is_none());

    // Wire round-trip preserves all fields.
    let wire = settlement.to_object();
    assert_eq!(ChatTurnSettlement::from_object(&wire), Some(settlement));
}

/// ts: applyChatTurnSettlement appends assistant message and updates metadata in O(1)
#[test]
fn apply_chat_turn_settlement_moves_the_head_and_refuses_a_chat_that_diverged() {
    let cached = obj(json!({
        "id": "c1",
        "title": "New Chat",
        "workspaceId": "ws_1",
        "providerId": "openai",
        "model": "gpt-5",
        "summaryRevision": "rev_1",
        "createdAt": 1000.0,
        "updatedAt": 1000.0,
        "messages": [
            { "id": "u1", "role": "user", "content": "Hello", "createdAt": 1000.0 }
        ]
    }));

    let incoming = obj(json!({
        "id": "a1",
        "role": "assistant",
        "content": "Hi there!",
        "createdAt": 1500.0
    }));
    let settlement = ChatTurnSettlement {
        chat_id: "c1".to_owned(),
        message: Some(incoming.clone()),
        meta: obj(json!({
            "id": "c1",
            "title": "Greeting",
            "workspaceId": "ws_1",
            "providerId": "openai",
            "model": "gpt-5",
            "lastAssistantAt": 1500.0,
            "lastAssistantSequence": 1.0,
            "lastAssistantMessageId": "a1",
            "createdAt": 1000.0,
            "updatedAt": 1500.0
        })),
        summary_revision: Some("rev_2".to_owned()),
        previous_summary_revision: Some("rev_1".to_owned()),
        message_count: 2,
    };

    let cached = ChatSettlementHead::of(&cached);
    let settled = ChatSettlementHead {
        chat_id: "c1".to_owned(),
        summary_revision: Some("rev_2".to_owned()),
        message_count: 2,
        last_message_id: Some("a1".to_owned()),
    };

    // 1. The settled reply joins the end, and the head names it.
    let mut head = cached.clone();
    assert_eq!(apply_chat_turn_settlement(Some(&mut head), &settlement), Ok(ChatSettlementMerge::Append));
    assert_eq!(head, settled);

    // 2. The same settlement again changes nothing.
    assert_eq!(apply_chat_turn_settlement(Some(&mut head), &settlement), Ok(ChatSettlementMerge::ReplaceLast));
    assert_eq!(head, settled);

    // 3. A turn that saved no message moves only the revision, once or again.
    let meta_only = ChatTurnSettlement { message: None, message_count: 1, ..settlement.clone() };
    let mut head = cached.clone();
    for _ in 0..2 {
        assert_eq!(apply_chat_turn_settlement(Some(&mut head), &meta_only), Ok(ChatSettlementMerge::MetaOnly));
        assert_eq!(head, ChatSettlementHead { summary_revision: Some("rev_2".to_owned()), ..cached.clone() });
    }

    // 4. Anything else is refused, and the head stays as it was.
    let some = |revision: &str| Some(revision.to_owned());
    let refused = |head: &ChatSettlementHead, settlement: &ChatTurnSettlement| {
        let mut after = head.clone();
        let reason = apply_chat_turn_settlement(Some(&mut after), settlement).unwrap_err();
        assert_eq!(&after, head, "a refused settlement moved the head");
        reason
    };
    assert_eq!(apply_chat_turn_settlement(None, &settlement), Err(ChatSettlementRejection::MissingCache));
    let other_chat = ChatTurnSettlement { chat_id: "other".to_owned(), ..settlement.clone() };
    assert_eq!(refused(&cached, &other_chat), ChatSettlementRejection::ChatIdMismatch);
    let revision_mismatches = [
        (cached.clone(), ChatTurnSettlement { previous_summary_revision: None, ..settlement.clone() }),
        (cached.clone(), ChatTurnSettlement { previous_summary_revision: some("rev_0"), ..settlement.clone() }),
        (cached.clone(), ChatTurnSettlement { summary_revision: some("rev_1"), ..settlement.clone() }),
        (cached.clone(), ChatTurnSettlement { summary_revision: None, ..settlement.clone() }),
        (ChatSettlementHead { summary_revision: None, ..cached.clone() }, settlement.clone()),
        (ChatSettlementHead { summary_revision: some("rev_3"), ..settled.clone() }, settlement.clone()),
        (ChatSettlementHead { summary_revision: some("rev_0"), ..cached.clone() }, meta_only.clone()),
    ];
    for (head, settlement) in &revision_mismatches {
        assert_eq!(refused(head, settlement), ChatSettlementRejection::RevisionMismatch, "{head:?} {settlement:?}");
    }
    let count_mismatches = [
        (cached.clone(), ChatTurnSettlement { message_count: 5, ..settlement.clone() }),
        (settled.clone(), ChatTurnSettlement { message_count: 3, ..settlement.clone() }),
        (cached.clone(), ChatTurnSettlement { message_count: 2, ..meta_only.clone() }),
    ];
    for (head, settlement) in &count_mismatches {
        assert_eq!(refused(head, settlement), ChatSettlementRejection::CountMismatch, "{head:?} {settlement:?}");
    }
}

#[test]
fn chat_store_coalesces_index_writes_keeps_transaction_markers_until_flush_and_recovers_after_crash() {
    let dir = tempfile::tempdir().unwrap();
    let timer = Arc::new(ManualTimer::default());
    let store = Arc::new(ChatStore::new(
        dir.path(),
        ChatStoreOptions {
            image_timer: Some(timer.clone()),
            index_flush_delay_ms: Some(50),
            ..ChatStoreOptions::default()
        },
    ));

    let index_writes = Arc::new(AtomicUsize::new(0));
    let iw = Arc::clone(&index_writes);
    let _sub = store.on_index_changed(move || {
        iw.fetch_add(1, Ordering::SeqCst);
    });

    let chat = store.create(NewChat { title: Some("Coalesced".into()), ..NewChat::default() }).unwrap();
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let baseline_writes = index_writes.load(Ordering::SeqCst);

    // Rapid append_message calls update the chat payload durably and coalesce index.json writes.
    store.append_message(&chat_id, &json!({ "role": "user", "content": "One" }), AppendMeta::default()).unwrap();
    store.append_message(&chat_id, &json!({ "role": "assistant", "content": "Two" }), AppendMeta::default()).unwrap();
    store.append_message(&chat_id, &json!({ "role": "user", "content": "Three" }), AppendMeta::default()).unwrap();

    assert_eq!(index_writes.load(Ordering::SeqCst), baseline_writes, "index writes should be coalesced before timer");
    assert_eq!(timer.pending_len(), 1, "one coalesced flush timer should be armed");
    let marker = dir.path().join(format!(".chat-transaction.{chat_id}.pending"));
    assert!(marker.exists(), "transaction marker must stay on disk until coalesced index flush commits");

    // Firing the coalesced timer commits ONE index.json rewrite and removes the marker.
    assert_eq!(timer.fire_all(), 1);
    assert_eq!(index_writes.load(Ordering::SeqCst), baseline_writes + 1, "3 appends coalesced into 1 index write");
    assert!(!marker.exists(), "transaction marker cleared once coalesced index flush committed");

    // Next append leaves marker on disk; list_summary_metadata flushes dirty index before reading.
    store.append_message(&chat_id, &json!({ "role": "assistant", "content": "Four" }), AppendMeta::default()).unwrap();
    assert!(marker.exists());
    let summaries = store.list_summary_metadata().unwrap();
    assert!(!marker.exists(), "list_summary_metadata flushes dirty coalesced index");
    assert_eq!(summaries.len(), 1);

    // Simulated crash before flush: fresh ChatStore reconciles the pending marker from <id>.json.
    store
        .append_message(&chat_id, &json!({ "role": "assistant", "content": "After crash" }), AppendMeta::default())
        .unwrap();
    assert!(marker.exists());
    let reopened = ChatStore::new(dir.path(), ChatStoreOptions::default());
    let recovered_list = reopened.list(None).unwrap();
    assert_eq!(recovered_list.len(), 1);
    assert!(!marker.exists(), "reopened store reconciles and clears leftover pending marker");
    let recovered_chat = reopened.get(&chat_id).unwrap().unwrap();
    assert_eq!(recovered_chat.get("messages").and_then(Value::as_array).unwrap().len(), 5);

    // Deleting a chat with a coalesced marker cleans the marker too.
    store
        .append_message(&chat_id, &json!({ "role": "user", "content": "Before delete" }), AppendMeta::default())
        .unwrap();
    assert!(marker.exists());
    store.remove(&chat_id).unwrap();
    assert!(!marker.exists(), "remove must clear tracked coalesced transaction marker");
}
