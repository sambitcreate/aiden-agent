//! port-of: main/services/empty-chat-migration.test.ts

use std::cell::RefCell;
use std::collections::HashSet;

use indexmap::IndexMap;

use aiden_chats::empty_chat_migration::{
    EmptyChatMigrationDeps, EmptyChatMigrationError, is_empty_chat_migration_state, is_legacy_empty_workspace_chat,
    migrate_empty_workspace_chats,
};
use aiden_chats::store::{ChatStore, ChatStoreError, ChatStoreOptions, NewChat};
use aiden_json::{Object, Value, json};

fn empty(id: &str) -> Value {
    json!({
        "id": id,
        "title": "New chat",
        "workspaceId": "default",
        "createdAt": 1,
        "updatedAt": 1,
        "messages": [],
    })
}

fn with_override(id: &str, key: &str, value: Value) -> Value {
    let mut chat = empty(id);
    if let Some(object) = chat.as_object_mut() {
        object.insert(key.to_owned(), value);
    }
    chat
}

fn without_workspace(id: &str) -> Value {
    let mut chat = empty(id);
    if let Some(object) = chat.as_object_mut() {
        object.remove("workspaceId");
    }
    chat
}

fn eligible(chat: &Value) -> Result<bool, EmptyChatMigrationError> {
    let workspace_ids: HashSet<String> = ["default", "worktree"].iter().map(|id| (*id).to_owned()).collect();
    let reserved: HashSet<String> = ["scheduled"].iter().map(|id| (*id).to_owned()).collect();
    Ok(chat.as_object().is_some_and(|chat| is_legacy_empty_workspace_chat(chat, &workspace_ids, &reserved)))
}

type EligibleFn = Box<dyn Fn(&Value) -> Result<bool, EmptyChatMigrationError>>;

struct State {
    records: RefCell<IndexMap<String, Value>>,
    state: std::rc::Rc<RefCell<Value>>,
    removed: RefCell<Vec<String>>,
    /// Fail the Nth (1-based) save.
    fail_save_at: RefCell<Option<usize>>,
    saves: RefCell<usize>,
    /// Fail removing this id once.
    fail_remove_once: RefCell<Option<String>>,
    fail_remove_always: RefCell<bool>,
    fail_list: RefCell<Option<String>>,
    fail_get: RefCell<Option<(String, String)>>,
    eligible_override: RefCell<Option<EligibleFn>>,
    warnings: RefCell<Vec<String>>,
}

fn harness(chats: Vec<Value>) -> State {
    State {
        records: RefCell::new(
            chats
                .into_iter()
                .map(|chat| {
                    let id = chat.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                    (id, chat)
                })
                .collect(),
        ),
        state: std::rc::Rc::new(RefCell::new(json!({ "version": 1, "pending": null, "complete": false }))),
        removed: RefCell::new(Vec::new()),
        fail_save_at: RefCell::new(None),
        saves: RefCell::new(0),
        fail_remove_once: RefCell::new(None),
        fail_remove_always: RefCell::new(false),
        fail_list: RefCell::new(None),
        fail_get: RefCell::new(None),
        eligible_override: RefCell::new(None),
        warnings: RefCell::new(Vec::new()),
    }
}

fn run(state: &State) -> Result<usize, EmptyChatMigrationError> {
    let load = || Ok(state.state.borrow().clone());
    let save = |next: Value| {
        let mut saves = state.saves.borrow_mut();
        *saves += 1;
        let fail_at = *state.fail_save_at.borrow();
        if fail_at == Some(*saves) {
            return Err(EmptyChatMigrationError::Message("receipt unavailable".to_owned()));
        }
        *state.state.borrow_mut() = next;
        Ok(())
    };
    let list = || {
        if let Some(message) = state.fail_list.borrow().clone() {
            return Err(EmptyChatMigrationError::Message(message));
        }
        Ok(state.records.borrow().values().cloned().collect())
    };
    let get = |id: &str| {
        if let Some((failed_id, message)) = state.fail_get.borrow().clone()
            && failed_id == id
        {
            return Err(EmptyChatMigrationError::Message(message));
        }
        Ok(state.records.borrow().get(id).cloned())
    };
    let eligible_fn = |chat: &Value| match state.eligible_override.borrow().as_ref() {
        Some(overridden) => overridden(chat),
        None => eligible(chat),
    };
    let remove = |id: &str, check: &dyn Fn(&Value) -> Result<(), EmptyChatMigrationError>| {
        if *state.fail_remove_always.borrow() {
            return Err(EmptyChatMigrationError::Message("interrupted".to_owned()));
        }
        let mut fail_once = state.fail_remove_once.borrow_mut();
        if fail_once.as_deref() == Some(id) {
            *fail_once = None;
            return Err(EmptyChatMigrationError::Message("disk unavailable".to_owned()));
        }
        drop(fail_once);
        if let Some(chat) = state.records.borrow().get(id).cloned() {
            check(&chat)?;
        }
        state.records.borrow_mut().shift_remove(id);
        state.removed.borrow_mut().push(id.to_owned());
        Ok(())
    };
    let on_preserved = |error: &EmptyChatMigrationError| state.warnings.borrow_mut().push(error.to_string());
    migrate_empty_workspace_chats(&EmptyChatMigrationDeps {
        load: &load,
        save: &save,
        list: &list,
        get: &get,
        eligible: &eligible_fn,
        remove: &remove,
        on_preserved: Some(&on_preserved),
    })
}

/// ts: only zero-message ordinary workspace chats qualify, regardless of title
#[test]
fn only_zero_message_ordinary_workspace_chats_qualify_regardless_of_title() {
    let state = harness(vec![
        empty("blank"),
        with_override("renamed", "title", Value::from("User title")),
        without_workspace("legacy"),
        with_override("tree", "workspaceId", Value::from("worktree")),
        with_override("bot", "botId", Value::from("bot-1")),
        with_override("assistant", "workspaceId", Value::from("assistant")),
        empty("telegram-123-default"),
        with_override("assistant-live:123", "workspaceId", Value::from("assistant")),
        with_override("unknown", "workspaceId", Value::from("missing")),
        empty("scheduled"),
        with_override("message", "messages", json!([{ "id": "m", "role": "user", "content": "", "createdAt": 1 }])),
        with_override(
            "assistant-message",
            "messages",
            json!([{ "id": "m", "role": "assistant", "content": "hello", "createdAt": 1 }]),
        ),
    ]);
    assert_eq!(run(&state).unwrap(), 4);
    assert_eq!(*state.removed.borrow(), vec!["blank", "renamed", "legacy", "tree"]);
    assert_eq!(*state.state.borrow(), json!({ "version": 1, "pending": [], "complete": true }));
    state.records.borrow_mut().insert("newer-empty".to_owned(), empty("newer-empty"));
    assert_eq!(run(&state).unwrap(), 0);
    assert!(state.records.borrow().contains_key("newer-empty"));
}

/// ts: partial deletion resumes only original snapshot, rechecking nonempty chats
#[test]
fn partial_deletion_resumes_only_original_snapshot_rechecking_nonempty_chats() {
    let state = harness(vec![empty("one"), empty("two"), empty("three")]);
    *state.fail_remove_once.borrow_mut() = Some("two".to_owned());
    assert!(run(&state).is_err());
    let pending_ids: Vec<String> = state
        .state
        .borrow()
        .get("pending")
        .and_then(Value::as_array)
        .map(|pending| {
            pending
                .iter()
                .filter_map(|candidate| candidate.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(pending_ids, vec!["two".to_owned(), "three".to_owned()]);
    state.records.borrow_mut().insert("newer".to_owned(), empty("newer"));
    state
        .records
        .borrow_mut()
        .get_mut("three")
        .and_then(Value::as_object_mut)
        .and_then(|chat| chat.get_mut("messages"))
        .and_then(Value::as_array_mut)
        .unwrap()
        .push(json!({ "id": "m", "role": "user", "content": "sent", "createdAt": 2 }));
    assert_eq!(run(&state).unwrap(), 1);
    assert_eq!(*state.removed.borrow(), vec!["one", "two"]);
    assert!(state.records.borrow().contains_key("newer"));
    assert!(state.records.borrow().contains_key("three"));
}

/// ts: failure saving initial snapshot deletes nothing; failure recording deletion is retryable
#[test]
fn failure_saving_initial_snapshot_deletes_nothing_failure_recording_deletion_is_retryable() {
    let state = harness(vec![empty("one")]);
    *state.fail_save_at.borrow_mut() = Some(1);
    let error = run(&state).unwrap_err();
    assert!(matches!(error, EmptyChatMigrationError::Snapshot(_)), "expected a snapshot error, got {error:?}");
    assert!(error.to_string().contains("snapshot could not be saved"));
    assert!(state.removed.borrow().is_empty());
    *state.fail_save_at.borrow_mut() = Some(2);
    *state.saves.borrow_mut() = 0;
    let error = run(&state).unwrap_err();
    assert!(error.to_string().contains("receipt unavailable"));
    assert_eq!(*state.removed.borrow(), vec!["one"]);
    *state.fail_save_at.borrow_mut() = None;
    assert_eq!(run(&state).unwrap(), 0);
    assert_eq!(state.state.borrow().get("complete").and_then(Value::as_bool), Some(true));
}

/// ts: corrupt and incomplete migration receipts fail closed
#[test]
fn corrupt_and_incomplete_migration_receipts_fail_closed() {
    for state in [
        Value::Null,
        json!({}),
        json!({ "version": 2, "pending": [], "complete": true }),
        json!({ "version": 1, "pending": ["../chat"], "complete": false }),
        json!({ "version": 1, "pending": ["a", "a"], "complete": false }),
        json!({ "version": 1, "pending": ["a"], "complete": true }),
        json!({ "version": 1, "pending": null, "complete": true }),
    ] {
        assert!(!is_empty_chat_migration_state(&state), "{state:?} must be refused");
    }
}

fn store_for(root: &std::path::Path) -> ChatStore {
    ChatStore::new(root.to_path_buf(), ChatStoreOptions::default())
}

/// ts: real chat files and summary rows are deleted while corrupt and populated payloads survive restart
#[test]
fn real_chat_files_and_summary_rows_are_deleted_while_corrupt_and_populated_payloads_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = store_for(root);
    for id in ["empty", "corrupt", "populated"] {
        store
            .create(NewChat { id: Some(id.to_owned()), workspace_id: Some("default".to_owned()), ..Default::default() })
            .unwrap();
    }
    store
        .append_message(
            "populated",
            &json!({ "id": "m1", "role": "user", "content": "hello", "createdAt": 1 }),
            Default::default(),
        )
        .unwrap();
    std::fs::write(root.join("corrupt.json"), "{broken").unwrap();
    let state = harness(Vec::new());
    let load = || Ok(state.state.borrow().clone());
    let save = |next: Value| {
        *state.state.borrow_mut() = next;
        Ok(())
    };
    let list = || {
        Ok(store
            .list(None)
            .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))?
            .into_iter()
            .map(Value::Object)
            .collect())
    };
    let get = |id: &str| {
        store
            .get(id)
            .map(|chat| chat.map(Value::Object))
            .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))
    };
    let eligible_fn = |chat: &Value| eligible(chat);
    let remove = |id: &str, check: &dyn Fn(&Value) -> Result<(), EmptyChatMigrationError>| {
        store
            .remove_if(
                id,
                Some(&|chat: Option<&Object>| {
                    if let Some(chat) = chat {
                        check(&Value::Object(chat.clone()))
                            .map_err(|error| ChatStoreError::Refused(error.to_string()))?;
                    }
                    Ok(())
                }),
            )
            .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))
    };
    let on_preserved = |_error: &EmptyChatMigrationError| {};
    let removed = migrate_empty_workspace_chats(&EmptyChatMigrationDeps {
        load: &load,
        save: &save,
        list: &list,
        get: &get,
        eligible: &eligible_fn,
        remove: &remove,
        on_preserved: Some(&on_preserved),
    })
    .unwrap();
    assert_eq!(removed, 1);
    assert!(!root.join("empty.json").exists());
    let kept: Vec<String> = std::fs::read_dir(root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".corrupt.json.") && name.ends_with(".corrupt"))
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(std::fs::read_to_string(root.join(&kept[0])).unwrap(), "{broken");
    let reopened = store_for(root);
    let populated = reopened.get("populated").unwrap().expect("populated chat");
    assert_eq!(
        populated
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| messages.first())
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str),
        Some("hello")
    );
    assert!(
        !reopened
            .list_summary_metadata()
            .unwrap()
            .iter()
            .any(|chat| chat.get("id").and_then(Value::as_str) == Some("empty"))
    );
}

/// ts: resume preserves a replacement chat reusing a candidate ID
#[test]
fn resume_preserves_a_replacement_chat_reusing_a_candidate_id() {
    let state = harness(vec![empty("reused")]);
    *state.fail_remove_always.borrow_mut() = true;
    assert!(run(&state).is_err());
    let mut replacement = empty("reused");
    if let Some(chat) = replacement.as_object_mut() {
        chat.insert("createdAt".to_owned(), Value::from(2.0));
        chat.insert("updatedAt".to_owned(), Value::from(2.0));
    }
    state.records.borrow_mut().insert("reused".to_owned(), replacement);
    *state.fail_remove_always.borrow_mut() = false;
    assert_eq!(run(&state).unwrap(), 0);
    assert!(state.records.borrow().contains_key("reused"));
    assert_eq!(state.state.borrow().get("complete").and_then(Value::as_bool), Some(true));
}

/// ts: eligibility errors occur after snapshot and preserve candidates without a later resweep
#[test]
fn eligibility_errors_occur_after_snapshot_and_preserve_candidates_without_a_later_resweep() {
    let state = harness(vec![empty("uncertain"), empty("healthy")]);
    let shared = state.state.clone();
    *state.eligible_override.borrow_mut() = Some(Box::new(move |chat: &Value| {
        assert!(
            !shared.borrow().get("pending").is_some_and(Value::is_null),
            "freeze identities before reading eligibility stores"
        );
        if chat.get("id").and_then(Value::as_str) == Some("uncertain") {
            return Err(EmptyChatMigrationError::Message("unreadable private journal".to_owned()));
        }
        Ok(true)
    }));
    assert_eq!(run(&state).unwrap(), 1);
    assert_eq!(state.warnings.borrow().len(), 1);
    assert!(state.records.borrow().contains_key("uncertain"));
    assert_eq!(state.state.borrow().get("complete").and_then(Value::as_bool), Some(true));
    state.records.borrow_mut().insert("later".to_owned(), empty("later"));
    *state.eligible_override.borrow_mut() = Some(Box::new(|_chat: &Value| Ok(true)));
    assert_eq!(run(&state).unwrap(), 0);
    assert!(state.records.borrow().contains_key("later"));
}

/// ts: initial enumeration errors use the startup-blocking snapshot error
#[test]
fn initial_enumeration_errors_use_the_startup_blocking_snapshot_error() {
    let state = harness(vec![empty("one")]);
    *state.fail_list.borrow_mut() = Some("unreadable index".to_owned());
    let error = run(&state).unwrap_err();
    assert!(matches!(error, EmptyChatMigrationError::Snapshot(_)), "expected a snapshot error, got {error:?}");
    assert_eq!(state.state.borrow().get("pending"), Some(&Value::Null));
    assert!(state.removed.borrow().is_empty());
}

/// ts: unreadable payloads are preserved without preventing healthy empty cleanup
#[test]
fn unreadable_payloads_are_preserved_without_preventing_healthy_empty_cleanup() {
    let state = harness(vec![empty("unreadable"), empty("healthy")]);
    *state.fail_get.borrow_mut() = Some(("unreadable".to_owned(), "unreadable payload".to_owned()));
    assert_eq!(run(&state).unwrap(), 1);
    assert!(state.records.borrow().contains_key("unreadable"));
    assert_eq!(state.state.borrow().get("complete").and_then(Value::as_bool), Some(true));
}

/// ts: cross-store final assertion does not reopen already-deleted private stores
#[test]
fn cross_store_final_assertion_does_not_reopen_already_deleted_private_stores() {
    let state = harness(vec![empty("one")]);
    let reads = std::rc::Rc::new(RefCell::new(0usize));
    let counted = reads.clone();
    *state.eligible_override.borrow_mut() = Some(Box::new(move |_chat: &Value| {
        *counted.borrow_mut() += 1;
        assert_eq!(*counted.borrow(), 1);
        Ok(true)
    }));
    let load = || Ok(state.state.borrow().clone());
    let save = |next: Value| {
        *state.state.borrow_mut() = next;
        Ok(())
    };
    let list = || Ok(state.records.borrow().values().cloned().collect());
    let get = |id: &str| Ok(state.records.borrow().get(id).cloned());
    let eligible_fn = |chat: &Value| (state.eligible_override.borrow().as_ref().unwrap())(chat);
    let remove = |id: &str, check: &dyn Fn(&Value) -> Result<(), EmptyChatMigrationError>| {
        if let Some(chat) = state.records.borrow().get(id).cloned() {
            check(&chat)?; // pre-delete fence
        }
        if let Some(chat) = state.records.borrow().get(id).cloned() {
            check(&chat)?; // application service rechecks after side-store cleanup
        }
        state.records.borrow_mut().shift_remove(id);
        state.removed.borrow_mut().push(id.to_owned());
        Ok(())
    };
    let on_preserved = |_error: &EmptyChatMigrationError| {};
    assert_eq!(
        migrate_empty_workspace_chats(&EmptyChatMigrationDeps {
            load: &load,
            save: &save,
            list: &list,
            get: &get,
            eligible: &eligible_fn,
            remove: &remove,
            on_preserved: Some(&on_preserved),
        })
        .unwrap(),
        1
    );
    assert_eq!(*reads.borrow(), 1);
}

/// ts: the empty-chat sweep never deletes a feature-owned chat
#[test]
fn the_empty_chat_sweep_never_deletes_a_feature_owned_chat() {
    let state = harness(vec![
        empty("blank"),
        with_override("design", "owner", json!({ "kind": "design-project", "projectId": "project-1" })),
    ]);
    assert_eq!(run(&state).unwrap(), 1);
    assert_eq!(*state.removed.borrow(), vec!["blank"]);
    assert!(state.records.borrow().contains_key("design"));
}
