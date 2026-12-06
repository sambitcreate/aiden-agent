//! port-of: main/services/staged-artifact-startup-recovery.test.ts

use aiden_chats::staged_recovery::{
    RecoveredArtifact, StagedArtifactRecoveryStore, StagedArtifactStartupRecovery, recover_staged_artifacts_at_startup,
};
use aiden_json::{Object, Value, json};

struct FakeStore {
    pending: Vec<String>,
    staged: Vec<(String, Value)>,
    seen: std::cell::RefCell<Vec<String>>,
}

impl StagedArtifactRecoveryStore for FakeStore {
    fn pending_chat_ids(&self) -> Result<Vec<String>, String> {
        Ok(self.pending.clone())
    }

    fn recover(
        &self,
        chats: &[Value],
        append: &mut dyn FnMut(RecoveredArtifact) -> Result<(), String>,
    ) -> Result<(), String> {
        for chat in chats {
            let id = chat.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            self.seen.borrow_mut().push(id.clone());
            if let Some((_, record)) = self.staged.iter().find(|(staged_id, _)| *staged_id == id) {
                append(RecoveredArtifact {
                    chat_id: id,
                    created_at: record.get("createdAt").and_then(Value::as_f64).unwrap_or(0.0),
                    model: record.get("model").and_then(Value::as_str).map(str::to_owned),
                    payloads: record.get("payload").and_then(Value::as_object).cloned().unwrap_or_default(),
                })?;
            }
        }
        Ok(())
    }
}

fn record(created_at: f64, model: Option<&str>, payload: Value) -> Value {
    let mut object = Object::new();
    object.insert("createdAt".to_owned(), Value::from(created_at));
    if let Some(model) = model {
        object.insert("model".to_owned(), Value::from(model));
    }
    object.insert("payload".to_owned(), payload);
    Value::Object(object)
}

/// ts: appends one interrupted assistant message carrying only the chosen payload
#[test]
fn appends_one_interrupted_assistant_message_carrying_only_the_chosen_payload() {
    let store = FakeStore {
        pending: vec!["a".to_owned(), "missing".to_owned(), "b".to_owned()],
        staged: vec![
            (
                "a".to_owned(),
                json!({ "createdAt": 10, "model": "m1", "payload": { "htmlArtifacts": ["html-a"], "attachments": ["img-a"] } }),
            ),
            ("b".to_owned(), json!({ "createdAt": 20, "payload": { "htmlArtifacts": ["html-b"], "attachments": [] } })),
        ],
        seen: std::cell::RefCell::new(Vec::new()),
    };
    let mut appended: Vec<(String, Value)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let load_chat = |chat_id: &str| Ok(if chat_id == "missing" { None } else { Some(json!({ "id": chat_id })) });
    let mut append_message = |chat_id: &str, message: Value| {
        appended.push((chat_id.to_owned(), message));
        Ok(())
    };
    let mut on_error = |error: String| errors.push(error);
    recover_staged_artifacts_at_startup(&mut StagedArtifactStartupRecovery {
        available: true,
        store: &store,
        payload_key: "htmlArtifacts",
        load_chat: &load_chat,
        append_message: &mut append_message,
        on_error: &mut on_error,
    });
    assert!(errors.is_empty());
    assert_eq!(*store.seen.borrow(), vec!["a".to_owned(), "b".to_owned()]);
    assert_eq!(
        appended,
        vec![
            (
                "a".to_owned(),
                json!({
                    "role": "assistant",
                    "content": "",
                    "htmlArtifacts": ["html-a"],
                    "createdAt": 10,
                    "model": "m1",
                    "providerFailure": { "version": 1, "category": "interrupted", "attempts": 1, "retryExhausted": false },
                }),
            ),
            (
                "b".to_owned(),
                json!({
                    "role": "assistant",
                    "content": "",
                    "htmlArtifacts": ["html-b"],
                    "createdAt": 20,
                    "providerFailure": { "version": 1, "category": "interrupted", "attempts": 1, "retryExhausted": false },
                }),
            ),
        ]
    );
    assert!(!appended[0].1.get("attachments").is_some(), "the other payload is not copied into the message");
    assert!(!appended[1].1.get("model").is_some());
}

/// ts: an unavailable store is never read
#[test]
fn an_unavailable_store_is_never_read() {
    struct CountingStore(std::cell::Cell<usize>);
    impl StagedArtifactRecoveryStore for CountingStore {
        fn pending_chat_ids(&self) -> Result<Vec<String>, String> {
            self.0.set(self.0.get() + 1);
            Ok(vec!["a".to_owned()])
        }
        fn recover(
            &self,
            _chats: &[Value],
            _append: &mut dyn FnMut(RecoveredArtifact) -> Result<(), String>,
        ) -> Result<(), String> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }
    }
    let store = CountingStore(std::cell::Cell::new(0));
    let load_chat = |_chat_id: &str| {
        store.0.set(store.0.get() + 1);
        Ok(None)
    };
    let mut append_message = |_chat_id: &str, _message: Value| Ok(());
    let mut on_error = |_error: String| panic!("nothing ran, so nothing fails");
    recover_staged_artifacts_at_startup(&mut StagedArtifactStartupRecovery {
        available: false,
        store: &store,
        payload_key: "attachments",
        load_chat: &load_chat,
        append_message: &mut append_message,
        on_error: &mut on_error,
    });
    assert_eq!(store.0.get(), 0);
}

/// ts: a failure is reported to onError instead of rejecting
#[test]
fn a_failure_is_reported_to_on_error_instead_of_rejecting() {
    let store = FakeStore {
        pending: vec!["a".to_owned()],
        staged: vec![("a".to_owned(), record(1.0, None, json!(["img"])))],
        seen: std::cell::RefCell::new(Vec::new()),
    };
    let mut errors: Vec<String> = Vec::new();
    let load_chat = |chat_id: &str| Ok(Some(json!({ "id": chat_id })));
    let mut append_message = |_chat_id: &str, _message: Value| Err("append failed".to_owned());
    let mut on_error = |error: String| errors.push(error);
    recover_staged_artifacts_at_startup(&mut StagedArtifactStartupRecovery {
        available: true,
        store: &store,
        payload_key: "attachments",
        load_chat: &load_chat,
        append_message: &mut append_message,
        on_error: &mut on_error,
    });
    assert_eq!(errors, vec!["append failed".to_owned()]);
}
