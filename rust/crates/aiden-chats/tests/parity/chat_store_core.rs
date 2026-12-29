//! port-of: main/services/chat-store-core.test.ts

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_chats::{AppendMeta, ChatStore, ChatStoreError, ChatStoreOptions, NewChat};
use aiden_json::{Object, Value, json};

use crate::support::{Hooks, Scratch, contents, id, messages, no_sync, parse_file, store, store_with, str_of};

fn user(content: &str) -> Value {
    json!({ "role": "user", "content": content })
}

fn assistant(content: &str) -> Value {
    json!({ "role": "assistant", "content": content })
}

fn auto_title<'a>() -> AppendMeta<'a> {
    AppendMeta { auto_title: true, ..Default::default() }
}

fn title_of(chat: Option<Object>) -> Option<String> {
    chat.and_then(|c| str_of(&c, "title").map(str::to_owned))
}

/// ts: seeds only the first user message and preserves a manual rename
#[test]
fn seeds_only_the_first_user_message_and_preserves_a_manual_rename() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat = store.create(NewChat { workspace_id: Some("workspace".into()), ..Default::default() }).unwrap();
    let seeded = store
        .append_message(
            &id(&chat),
            &user("Investigate reconnect failures after restart"),
            AppendMeta {
                auto_title: true,
                provider_id: Some("openai".into()),
                model: Some("gpt-test".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(str_of(&seeded, "title"), Some("Investigate reconnect failures after restart"));

    store.rename(&id(&chat), "Keep my title", None).unwrap();
    let replaced = store
        .replace_auto_title(&id(&chat), str_of(&seeded, "title").unwrap(), "Reconnect failure investigation", None)
        .unwrap();
    assert_eq!(replaced, None);
    assert_eq!(title_of(store.get(&id(&chat)).unwrap()).as_deref(), Some("Keep my title"));
}

/// ts: a rename, a replaced title, an auto-title and the first-message seed each tell title listeners once, after the write
#[test]
fn a_rename_a_replaced_title_an_auto_title_and_the_first_message_seed_each_tell_title_listeners_once_after_the_write() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat = store.create(NewChat { workspace_id: Some("workspace".into()), ..Default::default() }).unwrap();
    let chat_id = id(&chat);
    let seen: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let (listener_store, listener_seen, expected) = (Arc::downgrade(&store), seen.clone(), chat_id.clone());
    let _subscription = store.on_title_changed(move |changed| {
        assert_eq!(changed, expected);
        let meta = listener_store.upgrade().unwrap().get_meta(changed).unwrap();
        listener_seen.lock().unwrap().push(title_of(meta));
    });

    let seeded = store.append_message(&chat_id, &user("Sketch the pricing table"), auto_title()).unwrap();
    assert_eq!(*seen.lock().unwrap(), [Some("Sketch the pricing table".to_owned())]);

    store.replace_auto_title(&chat_id, str_of(&seeded, "title").unwrap(), "Pricing table", None).unwrap();
    assert_eq!(seen.lock().unwrap().last().cloned().flatten().as_deref(), Some("Pricing table"));

    store.replace_title_if_unchanged(&chat_id, "Pricing table", "Pricing table sketch").unwrap();
    assert_eq!(seen.lock().unwrap().len(), 3);
    assert_eq!(seen.lock().unwrap()[2].as_deref(), Some("Pricing table sketch"));

    store.rename(&chat_id, "Plans page", None).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 4);
    assert_eq!(seen.lock().unwrap()[3].as_deref(), Some("Plans page"));

    // A later message seeds nothing, so nobody is told.
    store.append_message(&chat_id, &user("And a footer"), auto_title()).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 4);
}

/// ts: title listeners hear only committed titles, and can write the chat from inside the listener
#[test]
fn title_listeners_hear_only_committed_titles_and_can_write_the_chat_from_inside_the_listener() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat = store.create(NewChat { workspace_id: Some("workspace".into()), ..Default::default() }).unwrap();
    let chat_id = id(&chat);
    let told = Arc::new(AtomicUsize::new(0));
    let (listener_store, listener_told) = (Arc::downgrade(&store), told.clone());
    let _subscription = store.on_title_changed(move |changed| {
        // A write that takes the chat's lock: it completes because the listener runs after the
        // lock is released.
        if listener_told.fetch_add(1, Ordering::SeqCst) == 0 {
            listener_store.upgrade().unwrap().rename(changed, "Renamed from the listener", None).unwrap();
        }
    });

    // The renderer document goes away while the seeded title is being written: the write fails.
    let checks = AtomicUsize::new(0);
    let is_current = || checks.fetch_add(1, Ordering::SeqCst) == 0;
    let failed = store.append_message(
        &chat_id,
        &user("Sketch the pricing table"),
        AppendMeta { auto_title: true, is_current: Some(&is_current), ..Default::default() },
    );
    assert!(failed.is_err());
    assert_eq!(told.load(Ordering::SeqCst), 0, "a failed write tells no one");

    store.append_message(&chat_id, &user("Sketch the pricing table"), auto_title()).unwrap();
    assert_eq!(title_of(store.get_meta(&chat_id).unwrap()).as_deref(), Some("Renamed from the listener"));
    assert_eq!(told.load(Ordering::SeqCst), 2, "the listener's own rename is heard too");
}

/// ts: a rename that changes nothing tells no one
#[test]
fn a_rename_that_changes_nothing_tells_no_one() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store.rename(&chat_id, "Same", None).unwrap();
    let told = Arc::new(AtomicUsize::new(0));
    let counter = told.clone();
    let subscription = store.on_title_changed(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    store.rename(&chat_id, "Same", None).unwrap();
    store.rename(&chat_id, "   ", None).unwrap();
    assert_eq!(store.replace_title_if_unchanged(&chat_id, "Other", "New").unwrap(), None);
    assert_eq!(store.replace_auto_title(&chat_id, "Other", "New", None).unwrap(), None);
    assert_eq!(told.load(Ordering::SeqCst), 0);

    subscription.unsubscribe();
    store.rename(&chat_id, "Changed", None).unwrap();
    assert_eq!(told.load(Ordering::SeqCst), 0);
}

/// ts: a title listener that throws does not fail the rename
#[test]
fn a_title_listener_that_throws_does_not_fail_the_rename() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    let later = Arc::new(AtomicUsize::new(0));
    let counter = later.clone();
    let _failing = store.on_title_changed(|_| panic!("listener failed"));
    let _counting = store.on_title_changed(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let renamed = store.rename(&chat_id, "Still renamed", None).unwrap();
    assert_eq!(str_of(&renamed, "title"), Some("Still renamed"));
    assert_eq!(later.load(Ordering::SeqCst), 1);
}

/// ts: serializes assistant persistence with a background title update
#[test]
fn serializes_assistant_persistence_with_a_background_title_update() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    let seeded = store.append_message(&chat_id, &user("Improve the title flow"), auto_title()).unwrap();
    let seed = str_of(&seeded, "title").unwrap().to_owned();

    std::thread::scope(|s| {
        s.spawn(|| store.append_message(&chat_id, &assistant("I can help with that."), AppendMeta::default()).unwrap());
        s.spawn(|| store.replace_auto_title(&chat_id, &seed, "Improve Chat Title Flow", None).unwrap());
    });

    let updated = store.get(&chat_id).unwrap().unwrap();
    assert_eq!(str_of(&updated, "title"), Some("Improve Chat Title Flow"));
    let roles: Vec<_> =
        messages(&updated).iter().map(|m| m.get("role").and_then(Value::as_str).unwrap().to_owned()).collect();
    assert_eq!(roles, ["user", "assistant"]);
}

/// ts: migrates legacy provider errors to closed metadata and scrubs the chat payload
#[test]
fn migrates_legacy_provider_errors_to_closed_metadata_and_scrubs_the_chat_payload() {
    let dir = Scratch::new("aiden-chat-provider-failure-migration-");
    let first = store(dir.path());
    let chat_id = id(&first.create(NewChat::default()).unwrap());
    let pi = json!({
        "role": "assistant", "content": [{ "type": "text", "text": "Saved partial" }],
        "api": "anthropic-messages", "provider": "anthropic", "model": "claude",
        "usage": { "input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 2,
                   "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 } },
        "stopReason": "error", "timestamp": 10
    });
    first
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "Saved partial", "pi": pi }),
            AppendMeta::default(),
        )
        .unwrap();
    let canary = "PRIVATE_LEGACY_PROVIDER_ERROR_a41d";
    let payload_path = dir.join(&format!("{chat_id}.json"));
    let mut legacy = parse_file(&payload_path);
    {
        let message = legacy.as_object_mut().unwrap().get_mut("messages").unwrap().as_array_mut().unwrap()[0]
            .as_object_mut()
            .unwrap();
        let pi = message.get_mut("pi").unwrap().as_object_mut().unwrap();
        pi.insert("errorMessage", format!("socket connection was closed {canary}").into());
        pi.insert("diagnostics", json!({ "privateCanary": canary }));
        message.remove("providerFailure");
    }
    fs::write(&payload_path, aiden_json::to_string(&legacy)).unwrap();

    let restarted = store(dir.path());
    let restored = restarted.get(&chat_id).unwrap().unwrap();
    let expected = json!({ "version": 1, "category": "network", "attempts": 0, "retryExhausted": false });
    assert_eq!(messages(&restored)[0].get("providerFailure"), Some(&expected));
    assert!(!aiden_json::to_string(&Value::Object(restored)).contains(canary));

    let migrated_bytes = fs::read_to_string(&payload_path).unwrap();
    assert!(!migrated_bytes.contains(canary));
    let migrated = aiden_json::parse(&migrated_bytes).unwrap();
    let message = &migrated.get("messages").unwrap().as_array().unwrap()[0];
    assert_eq!(message.get("providerFailure"), Some(&expected));
    assert!(message.get("pi").unwrap().get("errorMessage").is_none());
    assert!(message.get("pi").unwrap().get("diagnostics").is_none());
}

/// ts: chat payload writes are atomic when staged-file sync fails
#[test]
fn chat_payload_writes_are_atomic_when_staged_file_sync_fails() {
    let dir = Scratch::new("aiden-chat-sync-failure-");
    let reject = Arc::new(AtomicBool::new(false));
    let flag = reject.clone();
    let store = store_with(
        dir.path(),
        Hooks {
            sync_file: Some(Box::new(move |target| {
                if flag.load(Ordering::SeqCst) && target.to_string_lossy().ends_with(".chat-write.tmp") {
                    return Err(io::Error::other("injected payload sync failure"));
                }
                Ok(())
            })),
            sync_directory: Some(Box::new(|_| Ok(()))),
            on_read: None,
        },
    );
    let chat = store.create(NewChat { title: Some("Atomic payload".into()), ..Default::default() }).unwrap();
    let payload = format!("{}.json", id(&chat));
    let before = dir.read(&payload);

    reject.store(true, Ordering::SeqCst);
    let error = store.append_message(&id(&chat), &assistant("must not install"), AppendMeta::default()).unwrap_err();
    assert!(error.to_string().contains("injected payload sync failure"));
    reject.store(false, Ordering::SeqCst);

    assert_eq!(dir.read(&payload), before);
    assert_eq!(messages(&store.get(&id(&chat)).unwrap().unwrap()).len(), 0);
    assert!(!dir.names().iter().any(|n| n.ends_with(".chat-write.tmp")));
}

/// ts: post-rename directory sync failure never publishes a partial chat or advances the index
#[test]
fn post_rename_directory_sync_failure_never_publishes_a_partial_chat_or_advances_the_index() {
    let dir = Scratch::new("aiden-chat-dir-sync-failure-");
    let syncs = Arc::new(AtomicUsize::new(0));
    let reject_at = Arc::new(AtomicUsize::new(0));
    let (count, at) = (syncs.clone(), reject_at.clone());
    let store = store_with(
        dir.path(),
        Hooks {
            sync_file: Some(Box::new(|_| Ok(()))),
            sync_directory: Some(Box::new(move |_| {
                let n = count.fetch_add(1, Ordering::SeqCst) + 1;
                if n == at.load(Ordering::SeqCst) {
                    return Err(io::Error::other("injected directory sync failure"));
                }
                Ok(())
            })),
            on_read: None,
        },
    );
    let chat_id =
        id(&store.create(NewChat { title: Some("Durable assistant reference".into()), ..Default::default() }).unwrap());
    let index_before = dir.read("index.json");

    // The intent creation has its own durability barrier. Fail the following payload-rename
    // barrier so the installed payload must be reconciled.
    reject_at.store(syncs.load(Ordering::SeqCst) + 2, Ordering::SeqCst);
    let message = json!({
        "role": "assistant", "content": "whole message",
        "subagents": { "version": 1, "generationId": "generation-durable", "runIds": ["run-durable"], "total": 1,
                       "completed": 1, "failed": 0, "timedOut": 0, "interrupted": 0 }
    });
    let error = store.append_message(&chat_id, &message, AppendMeta::default()).unwrap_err();
    assert!(error.to_string().contains("injected directory sync failure"));
    reject_at.store(0, Ordering::SeqCst);

    let installed = parse_file(&dir.join(&format!("{chat_id}.json")));
    let stored = installed.get("messages").unwrap().as_array().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].get("content").and_then(Value::as_str), Some("whole message"));
    assert_eq!(stored[0].get("subagents").unwrap().get("runIds"), Some(&json!(["run-durable"])));
    assert_eq!(dir.read("index.json"), index_before);
    assert!(!dir.names().iter().any(|n| n.ends_with(".chat-write.tmp")));
    let before_retry = syncs.load(Ordering::SeqCst);
    assert_eq!(contents(&store.get(&chat_id).unwrap().unwrap()), ["whole message"]);
    assert!(syncs.load(Ordering::SeqCst) > before_retry);
}

/// ts: a directory-sync failure while creating the transaction marker does not wedge later writes to that chat
#[test]
fn a_directory_sync_failure_while_creating_the_transaction_marker_does_not_wedge_later_writes_to_that_chat() {
    let dir = Scratch::new("aiden-chat-marker-sync-failure-");
    let fail_next = Arc::new(AtomicBool::new(false));
    let flag = fail_next.clone();
    let store = store_with(
        dir.path(),
        Hooks {
            sync_file: Some(Box::new(|_| Ok(()))),
            sync_directory: Some(Box::new(move |_| {
                if flag.swap(false, Ordering::SeqCst) {
                    return Err(io::Error::other("injected marker sync failure"));
                }
                Ok(())
            })),
            on_read: None,
        },
    );
    let chat_id = id(&store.create(NewChat { title: Some("Marker barrier".into()), ..Default::default() }).unwrap());
    let marker = dir.join(&format!(".chat-transaction.{chat_id}.pending"));

    // The marker barrier is the first directory sync of an append.
    fail_next.store(true, Ordering::SeqCst);
    let error = store.append_message(&chat_id, &user("lost"), AppendMeta::default()).unwrap_err();
    assert!(error.to_string().contains("injected marker sync failure"));
    assert!(marker.exists());

    store.append_message(&chat_id, &user("retry"), AppendMeta::default()).unwrap();
    assert!(!marker.exists());
    assert_eq!(contents(&store.get(&chat_id).unwrap().unwrap()), ["retry"]);
    store.rename(&chat_id, "Renamed after retry", None).unwrap();
    let reopened = store_with(dir.path(), no_sync());
    let persisted = reopened.get(&chat_id).unwrap().unwrap();
    assert_eq!(str_of(&persisted, "title"), Some("Renamed after retry"));
    assert_eq!(messages(&persisted).len(), 1);
}

/// ts: a stale transaction marker found by an initialized store is reconciled on the next write
#[test]
fn a_stale_transaction_marker_found_by_an_initialized_store_is_reconciled_on_the_next_write() {
    let dir = Scratch::new("aiden-chat-stale-marker-");
    let store = store_with(dir.path(), no_sync());
    let chat_id = id(&store.create(NewChat { title: Some("Stale marker".into()), ..Default::default() }).unwrap());
    let marker = dir.join(&format!(".chat-transaction.{chat_id}.pending"));
    // A marker left behind outside this store's own write path must not block the chat.
    fs::write(&marker, "1\n").unwrap();

    let error = store.append_message(&chat_id, &user("blocked"), AppendMeta::default()).unwrap_err();
    assert!(matches!(&error, ChatStoreError::Io(e) if e.kind() == io::ErrorKind::AlreadyExists), "{error}");
    store.append_message(&chat_id, &user("admitted"), AppendMeta::default()).unwrap();
    assert!(!marker.exists());
    assert_eq!(contents(&store.get(&chat_id).unwrap().unwrap()), ["admitted"]);
}

/// ts: chat payloads use owner-only mode and leave no staging files
#[test]
fn chat_payloads_use_owner_only_mode_and_leave_no_staging_files() {
    let dir = Scratch::new("aiden-chat-payload-mode-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat { title: Some("Private payload".into()), ..Default::default() }).unwrap());
    store.append_message(&chat_id, &assistant("persisted"), AppendMeta::default()).unwrap();
    let mode = fs::metadata(dir.join(&format!("{chat_id}.json"))).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert!(!dir.names().iter().any(|n| n.ends_with(".chat-write.tmp")));
}

/// ts: transaction intent reconciles title metadata after payload commit
#[test]
fn transaction_intent_reconciles_title_metadata_after_payload_commit() {
    let dir = Scratch::new("aiden-chat-title-recovery-");
    let fail = Arc::new(AtomicBool::new(false));
    let flag = fail.clone();
    let interrupted = store_with(
        dir.path(),
        Hooks {
            sync_directory: Some(Box::new(|_| Ok(()))),
            sync_file: Some(Box::new(move |target| {
                if flag.load(Ordering::SeqCst) && target.to_string_lossy().ends_with(".index-write.tmp") {
                    return Err(io::Error::other("injected title index failure"));
                }
                Ok(())
            })),
            on_read: None,
        },
    );
    let chat_id =
        id(&interrupted.create(NewChat { title: Some("Before rename".into()), ..Default::default() }).unwrap());
    fail.store(true, Ordering::SeqCst);
    let error = interrupted.rename(&chat_id, "After rename", None).unwrap_err();
    assert!(error.to_string().contains("injected title index failure"));

    let restarted = store(dir.path());
    let listed = restarted.list(None).unwrap();
    assert_eq!(
        listed.iter().find(|e| str_of(e, "id") == Some(&chat_id)).and_then(|e| str_of(e, "title")),
        Some("After rename")
    );
    assert_eq!(title_of(restarted.get(&chat_id).unwrap()).as_deref(), Some("After rename"));
}

/// ts: persists reasoning only on assistant messages
#[test]
fn persists_reasoning_only_on_assistant_messages() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "Final answer.", "reasoning": "Compare the available options." }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(&chat_id, &json!({ "role": "user", "content": "A renderer cannot attach reasoning here.", "reasoning": "Spoofed reasoning" }), AppendMeta::default())
        .unwrap();
    let updated = messages(&store.get(&chat_id).unwrap().unwrap());
    assert_eq!(updated[0].get("reasoning").and_then(Value::as_str), Some("Compare the available options."));
    assert_eq!(updated[1].get("reasoning"), None);
}

/// ts: renderer ownership is checked again at the atomic append commit
#[test]
fn renderer_ownership_is_checked_again_at_the_atomic_append_commit() {
    let dir = Scratch::new("aiden-chat-owner-guard-");
    let current = Arc::new(AtomicBool::new(true));
    let flag = current.clone();
    let store = store_with(
        dir.path(),
        Hooks {
            sync_file: Some(Box::new(move |target| {
                if target.to_string_lossy().ends_with(".chat-write.tmp") {
                    flag.store(false, Ordering::SeqCst);
                }
                Ok(())
            })),
            sync_directory: Some(Box::new(|_| Ok(()))),
            on_read: None,
        },
    );
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    current.store(true, Ordering::SeqCst);
    let is_current = || current.load(Ordering::SeqCst);
    let error = store
        .append_message(
            &chat_id,
            &user("Must not commit"),
            AppendMeta { is_current: Some(&is_current), ..Default::default() },
        )
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("no longer active"));
    current.store(true, Ordering::SeqCst);
    assert!(messages(&store.get(&chat_id).unwrap().unwrap()).is_empty());
}

/// ts: chat creation rechecks renderer authority at its atomic commit
#[test]
fn chat_creation_rechecks_renderer_authority_at_its_atomic_commit() {
    let dir = Scratch::new("aiden-chat-create-owner-guard-");
    let current = Arc::new(AtomicBool::new(true));
    let flag = current.clone();
    let store = store_with(
        dir.path(),
        Hooks {
            sync_file: Some(Box::new(move |target| {
                if target.to_string_lossy().ends_with(".chat-write.tmp") {
                    flag.store(false, Ordering::SeqCst);
                }
                Ok(())
            })),
            sync_directory: Some(Box::new(|_| Ok(()))),
            on_read: None,
        },
    );
    let fence = || {
        if current.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(ChatStoreError::Refused("The renderer document is no longer active.".into()))
        }
    };
    let error = store
        .create(NewChat { title: Some("Must not commit".into()), assert_current: Some(&fence), ..Default::default() })
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("no longer active"));
    assert!(store.list(None).unwrap().is_empty());
}

/// ts: an explicit generated rename preserves a newer manual title
#[test]
fn an_explicit_generated_rename_preserves_a_newer_manual_title() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat { title: Some("Original title".into()), ..Default::default() }).unwrap());
    store.rename(&chat_id, "Manual title wins", None).unwrap();
    assert_eq!(store.replace_title_if_unchanged(&chat_id, "Original title", "Generated Apple title").unwrap(), None);
    assert_eq!(title_of(store.get(&chat_id).unwrap()).as_deref(), Some("Manual title wins"));
}

/// ts: preserves every index entry during concurrent chat creation
#[test]
fn preserves_every_index_entry_during_concurrent_chat_creation() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    std::thread::scope(|s| {
        for index in 0..12 {
            let store = &store;
            s.spawn(move || {
                store.create(NewChat { title: Some(format!("Chat {index}")), ..Default::default() }).unwrap()
            });
        }
    });
    let chats = store.list(None).unwrap();
    assert_eq!(chats.len(), 12);
    let ids: std::collections::HashSet<_> = chats.iter().map(id).collect();
    assert_eq!(ids.len(), 12);
}

/// ts: a torn chat payload is set aside with its bytes intact and counted
#[test]
fn a_torn_chat_payload_is_set_aside_with_its_bytes_intact_and_counted() {
    let dir = Scratch::new("aiden-chat-quarantine-");
    let notices = Arc::new(AtomicUsize::new(0));
    let counter = notices.clone();
    let store = Arc::new(aiden_chats::ChatStore::new(
        dir.path(),
        aiden_chats::ChatStoreOptions {
            on_quarantine: Some(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            })),
            ..Default::default()
        },
    ));
    let damaged = id(&store.create(NewChat { title: Some("Damaged".into()), ..Default::default() }).unwrap());
    let survivor = id(&store.create(NewChat { title: Some("Survivor".into()), ..Default::default() }).unwrap());
    let torn = format!(r#"{{"id":"{damaged}","title":"Damaged","messages":[{{"role":"us"#);
    dir.write(&format!("{damaged}.json"), &torn);

    assert_eq!(store.get(&damaged).unwrap(), None);
    assert_eq!(store.list(None).unwrap().iter().map(id).collect::<Vec<_>>(), std::slice::from_ref(&survivor));
    assert!(!dir.join(&format!("{damaged}.json")).exists());
    let aside: Vec<_> = dir
        .names()
        .into_iter()
        .filter(|n| n.starts_with(&format!(".{damaged}.json.")) && n.ends_with(".corrupt"))
        .collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(dir.read(&aside[0]), torn);
    assert_eq!(store.quarantined_payload_count().unwrap(), 1);
    assert_eq!(notices.load(Ordering::SeqCst), 1);

    let restarted = crate::support::store(dir.path());
    assert_eq!(restarted.quarantined_payload_count().unwrap(), 1);
    assert_eq!(restarted.list(None).unwrap().iter().map(id).collect::<Vec<_>>(), [survivor]);
}

/// ts: legacy indented chat payloads still load and are rewritten compactly
#[test]
fn legacy_indented_chat_payloads_still_load_and_are_rewritten_compactly() {
    let dir = Scratch::new("aiden-chat-indented-");
    let chat = json!({
        "id": "indented-chat", "title": "Indented", "workspaceId": "default", "createdAt": 10, "updatedAt": 20,
        "messages": [{ "id": "m1", "role": "user", "content": "Hello", "createdAt": 10 }]
    });
    dir.write("index.json", &aiden_json::to_string_pretty(&json!([chat.clone()])));
    dir.write("indented-chat.json", &aiden_json::to_string_pretty(&chat));
    let store = store(dir.path());
    assert_eq!(str_of(&store.list(None).unwrap()[0], "title"), Some("Indented"));
    store.append_message("indented-chat", &assistant("Hi"), AppendMeta::default()).unwrap();

    let restarted = crate::support::store(dir.path());
    assert_eq!(contents(&restarted.get("indented-chat").unwrap().unwrap()), ["Hello", "Hi"]);
    assert!(!dir.read("indented-chat.json").contains('\n'));
}

/// ts: rejects a valid chat payload whose identity differs from its storage key
#[test]
fn rejects_a_valid_chat_payload_whose_identity_differs_from_its_storage_key() {
    let dir = Scratch::new("aiden-chat-mismatched-id-");
    let store = store(dir.path());
    let mut chat = store.create(NewChat { title: Some("Storage-bound chat".into()), ..Default::default() }).unwrap();
    let chat_id = id(&chat);
    chat.insert("id", "different-chat-id".into());
    dir.write(&format!("{chat_id}.json"), &aiden_json::to_string(&Value::Object(chat)));
    assert_eq!(store.get(&chat_id).unwrap(), None);
}

fn without_messages(chat: &Object) -> Value {
    let mut meta = chat.clone();
    meta.remove("messages");
    Value::Object(meta)
}

/// ts: a fully valid index is rebound to same-id payloads and canonical payload metadata
#[test]
fn a_fully_valid_index_is_rebound_to_same_id_payloads_and_canonical_payload_metadata() {
    let dir = Scratch::new("aiden-chat-valid-index-binding-");
    let initial = store(dir.path());
    let missing =
        initial.create(NewChat { title: Some("Missing payload ghost".into()), ..Default::default() }).unwrap();
    let mismatched =
        initial.create(NewChat { title: Some("Mismatched payload ghost".into()), ..Default::default() }).unwrap();
    let survivor = initial
        .create(NewChat {
            title: Some("Canonical payload title".into()),
            workspace_id: Some("payload-workspace".into()),
            provider_id: Some("payload-provider".into()),
            model: Some("payload-model".into()),
            ..Default::default()
        })
        .unwrap();
    fs::remove_file(dir.join(&format!("{}.json", id(&missing)))).unwrap();
    let mut foreign = mismatched.clone();
    foreign.insert("id", "different-chat-id".into());
    dir.write(&format!("{}.json", id(&mismatched)), &aiden_json::to_string(&Value::Object(foreign)));
    let mut stale = without_messages(&survivor);
    let updated = survivor.get("updatedAt").and_then(Value::as_f64).unwrap();
    let o = stale.as_object_mut().unwrap();
    o.insert("title", "Stale index title".into());
    o.insert("workspaceId", "stale-index-workspace".into());
    o.insert("providerId", "stale-index-provider".into());
    o.insert("model", "stale-index-model".into());
    o.insert("updatedAt", (updated - 1.0).into());
    dir.write(
        "index.json",
        &aiden_json::to_string(&json!([without_messages(&missing), without_messages(&mismatched), stale])),
    );

    let restarted = crate::support::store(dir.path());
    assert!(restarted.list(Some("stale-index-workspace")).unwrap().is_empty());
    let listed: Vec<Value> =
        restarted.list(Some("payload-workspace")).unwrap().into_iter().map(Value::Object).collect();
    assert_eq!(listed, vec![without_messages(&survivor)]);
    assert_eq!(parse_file(&dir.join("index.json")), json!([without_messages(&survivor)]));
    assert!(!dir.names().iter().any(|n| n.starts_with(".index.json.") && n.ends_with(".corrupt")));
}

/// ts: summary metadata fails closed when chat state exists without an index
#[test]
fn summary_metadata_fails_closed_when_chat_state_exists_without_an_index() {
    let dir = Scratch::new("aiden-chat-summary-missing-index-");
    let payload = dir.join("crash-left-chat.json");
    fs::write(&payload, r#"{"messages":["must not be read"]}"#).unwrap();
    let reads: Arc<Mutex<Vec<String>>> = Arc::default();
    let (seen, watched) = (reads.clone(), payload.clone());
    let store = store_with(
        dir.path(),
        Hooks {
            on_read: Some(Box::new(move |target| {
                if target == watched {
                    seen.lock().unwrap().push(target.display().to_string());
                }
            })),
            ..Default::default()
        },
    );
    let error = store.list_summary_metadata().unwrap_err();
    assert!(error.to_string().contains("summary index is unavailable"));
    assert!(reads.lock().unwrap().is_empty());
    fs::remove_file(&payload).unwrap();
    assert!(store.list_summary_metadata().unwrap().is_empty());
}

/// ts: loads legacy Gemini chat identities through the native Google provider
#[test]
fn loads_legacy_gemini_chat_identities_through_the_native_google_provider() {
    let dir = Scratch::new("aiden-chat-google-migration-");
    let chat = json!({
        "id": "legacy-chat", "title": "Legacy Gemini", "workspaceId": "default", "providerId": "gemini",
        "model": "gemini-2.5-pro", "createdAt": 10, "updatedAt": 20, "messages": []
    });
    dir.write("index.json", &aiden_json::to_string(&json!([chat.clone()])));
    dir.write("legacy-chat.json", &aiden_json::to_string(&chat));
    let store = store(dir.path());
    assert_eq!(str_of(&store.list(None).unwrap()[0], "providerId"), Some("google"));
    assert_eq!(store.get("legacy-chat").unwrap().as_ref().and_then(|c| str_of(c, "providerId")), Some("google"));
}

fn meta_for(store: &aiden_chats::ChatStore, chat_id: &str) -> Object {
    store.list(None).unwrap().into_iter().find(|m| str_of(m, "id") == Some(chat_id)).unwrap()
}

/// ts: the summary index records when assistant output was last persisted
#[test]
fn the_summary_index_records_when_assistant_output_was_last_persisted() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store.append_message(&chat_id, &user("Hello"), AppendMeta::default()).unwrap();
    assert_eq!(meta_for(&store, &chat_id).get("lastAssistantAt"), None);

    store.append_message(&chat_id, &assistant("Hi there"), AppendMeta::default()).unwrap();
    let replied = store.get(&chat_id).unwrap().unwrap();
    let assistant_at = messages(&replied)
        .iter()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .unwrap()
        .get("createdAt")
        .cloned();
    let after = meta_for(&store, &chat_id);
    assert_eq!(after.get("lastAssistantAt").cloned(), assistant_at);
    assert_eq!(after.get("lastAssistantSequence"), Some(&json!(1)));

    // A later user turn does not move the assistant output time.
    store.append_message(&chat_id, &user("Thanks"), AppendMeta::default()).unwrap();
    let after_user = meta_for(&store, &chat_id);
    assert_eq!(after_user.get("lastAssistantAt").cloned(), assistant_at);
    assert_eq!(after_user.get("lastAssistantSequence"), Some(&json!(1)));
    assert_eq!(after_user.get("lastAssistantFailed"), None);
}

/// ts: a failed turn counts as new assistant output and is marked failed until a reply succeeds
#[test]
fn a_failed_turn_counts_as_new_assistant_output_and_is_marked_failed_until_a_reply_succeeds() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store.append_message(&chat_id, &user("Hello"), AppendMeta::default()).unwrap();
    let failure = json!({ "role": "assistant", "content": "", "providerFailure": { "version": 1, "category": "network", "attempts": 1, "retryExhausted": false } });
    store.append_message(&chat_id, &failure, AppendMeta::default()).unwrap();
    let failed = store.get(&chat_id).unwrap().unwrap();
    let failed_at = messages(&failed).last().unwrap().get("createdAt").cloned();
    let after = meta_for(&store, &chat_id);
    assert_eq!(after.get("lastAssistantAt").cloned(), failed_at);
    assert_eq!(after.get("lastAssistantSequence"), Some(&json!(1)));
    assert_eq!(after.get("lastAssistantFailed"), Some(&json!(true)));

    // The flag survives a cold index read.
    let reopened = crate::support::store(dir.path());
    assert_eq!(meta_for(&reopened, &chat_id).get("lastAssistantFailed"), Some(&json!(true)));

    store.append_message(&chat_id, &user("Try again"), AppendMeta::default()).unwrap();
    store.append_message(&chat_id, &assistant("Done this time"), AppendMeta::default()).unwrap();
    let recovered = meta_for(&store, &chat_id);
    assert_eq!(recovered.get("lastAssistantSequence"), Some(&json!(3)));
    assert_eq!(recovered.get("lastAssistantFailed"), None);

    // A Stop is a cancellation, not a failure.
    store.append_message(&chat_id, &user("Another"), AppendMeta::default()).unwrap();
    let stopped = json!({ "role": "assistant", "content": "Partial",
        "timeline": { "version": 3, "generationId": "gen-stop", "status": "cancelled", "startedAt": 1, "finishedAt": 2, "steps": [] } });
    store.append_message(&chat_id, &stopped, AppendMeta::default()).unwrap();
    assert_eq!(meta_for(&store, &chat_id).get("lastAssistantFailed"), None);

    // A runtime failure after partial text has no provider failure, only a failed timeline.
    store.append_message(&chat_id, &user("Once more"), AppendMeta::default()).unwrap();
    let runtime = json!({ "role": "assistant", "content": "Partial before the runtime failed",
        "timeline": { "version": 3, "generationId": "gen-host", "status": "failed", "startedAt": 1, "finishedAt": 2, "steps": [] } });
    store.append_message(&chat_id, &runtime, AppendMeta::default()).unwrap();
    assert_eq!(meta_for(&store, &chat_id).get("lastAssistantFailed"), Some(&json!(true)));
}

/// ts: a started chat keeps who started it across a restart, and a damaged record drops only that
#[test]
fn a_started_chat_keeps_who_started_it_across_a_restart_and_a_damaged_record_drops_only_that() {
    let dir = Scratch::new("aiden-started-by-store-");
    let store = store(dir.path());
    let started_by = json!({ "version": 1, "kind": "chat", "chatId": "lead-1", "at": 1_000 });
    let new = |title: Option<&str>, started: Option<Value>| NewChat {
        workspace_id: Some("workspace-1".into()),
        title: title.map(str::to_owned),
        started_by: started,
        ..Default::default()
    };
    let child = id(&store.create(new(Some("Run the tests"), Some(started_by.clone()))).unwrap());
    let plain = id(&store.create(new(None, None)).unwrap());
    let by_bot = json!({ "version": 1, "kind": "bot", "botId": "bot-cos", "chatId": "bot-chat-1", "at": 2_000 });
    let bot_started = id(&store.create(new(Some("Fix the review job"), Some(by_bot.clone()))).unwrap());
    let mut app = started_by.clone();
    app.as_object_mut().unwrap().insert("kind", "app".into());
    assert!(store.create(new(None, Some(app))).is_err());
    // A Bot record must name its Bot; a chat record must not.
    let mut nameless = started_by.clone();
    nameless.as_object_mut().unwrap().insert("kind", "bot".into());
    assert!(store.create(new(None, Some(nameless))).is_err());
    let mut named = started_by.clone();
    named.as_object_mut().unwrap().insert("botId", "bot-cos".into());
    assert!(store.create(new(None, Some(named))).is_err());

    let restarted = crate::support::store(dir.path());
    assert_eq!(restarted.get(&child).unwrap().unwrap().get("startedBy"), Some(&started_by));
    assert_eq!(restarted.get_meta(&child).unwrap().unwrap().get("startedBy"), Some(&started_by));
    assert!(!restarted.get(&plain).unwrap().unwrap().contains_key("startedBy"));
    assert_eq!(restarted.get_meta(&bot_started).unwrap().unwrap().get("startedBy"), Some(&by_bot));

    let file = dir.join(&format!("{child}.json"));
    let mut payload = parse_file(&file);
    payload.as_object_mut().unwrap().insert(
        "startedBy",
        json!({ "version": 1, "kind": "chat", "chatId": "../escape", "at": 1_000, "extra": true }),
    );
    fs::write(&file, aiden_json::to_string(&payload)).unwrap();
    let damaged = crate::support::store(dir.path()).get(&child).unwrap().unwrap();
    assert_eq!(str_of(&damaged, "title"), Some("Run the tests"));
    assert!(!damaged.contains_key("startedBy"));

    // A Bot record whose Bot id is damaged is dropped too, never read as a chat's.
    let bot_file = dir.join(&format!("{bot_started}.json"));
    let mut bot_payload = parse_file(&bot_file);
    let mut damaged_by = by_bot.clone();
    damaged_by.as_object_mut().unwrap().insert("botId", "../escape".into());
    bot_payload.as_object_mut().unwrap().insert("startedBy", damaged_by);
    fs::write(&bot_file, aiden_json::to_string(&bot_payload)).unwrap();
    let damaged_bot = crate::support::store(dir.path()).get(&bot_started).unwrap().unwrap();
    assert_eq!(str_of(&damaged_bot, "title"), Some("Fix the review job"));
    assert!(!damaged_bot.contains_key("startedBy"));
}

/// ts: a turn's thinking level is saved in the same write as its message, survives restart, and only on a regular chat with a model
#[test]
fn a_turns_thinking_level_is_saved_in_the_same_write_as_its_message_survives_restart_and_only_on_a_regular_chat_with_a_model()
 {
    let dir = Scratch::new("aiden-chat-thinking-level-");
    let first = store(dir.path());
    let chat_id = id(&first
        .create(NewChat {
            workspace_id: Some("workspace".into()),
            provider_id: Some("openai".into()),
            model: Some("model-a".into()),
            ..Default::default()
        })
        .unwrap());
    let with_level = |level: Option<Option<&str>>| AppendMeta {
        provider_id: Some("openai".into()),
        model: Some("model-b".into()),
        thinking_level: level.map(|l| l.map(str::to_owned)),
        ..Default::default()
    };

    let saved = first.append_message(&chat_id, &user("Think harder"), with_level(Some(Some("high")))).unwrap();
    assert_eq!(str_of(&saved, "model"), Some("model-b"));
    assert_eq!(str_of(&saved, "thinkingLevel"), Some("high"));
    let restored = crate::support::store(dir.path()).get(&chat_id).unwrap().unwrap();
    assert_eq!(str_of(&restored, "thinkingLevel"), Some("high"));
    assert_eq!(contents(&restored).last().map(String::as_str), Some("Think harder"));

    // An invalid level writes nothing at all, not even the message.
    let error = first.append_message(&chat_id, &user("Never stored"), with_level(Some(Some("extreme")))).unwrap_err();
    assert!(error.to_string().contains("Invalid thinking level"));
    let after_refusal = crate::support::store(dir.path()).get(&chat_id).unwrap().unwrap();
    assert_eq!(messages(&after_refusal).len(), 1);
    assert_eq!(str_of(&after_refusal, "thinkingLevel"), Some("high"));

    // Omitted leaves the level; null clears it.
    let same = first.append_message(&chat_id, &user("Same"), AppendMeta::default()).unwrap();
    assert_eq!(str_of(&same, "thinkingLevel"), Some("high"));
    let cleared = first.append_message(&chat_id, &user("Default"), with_level(Some(None))).unwrap();
    assert!(!cleared.contains_key("thinkingLevel"));

    let bot = id(&first
        .create(NewChat {
            bot_id: Some("bot:level-owner".into()),
            provider_id: Some("openai".into()),
            model: Some("model-a".into()),
            ..Default::default()
        })
        .unwrap());
    let bot_saved = first
        .append_message(
            &bot,
            &user("Hi"),
            AppendMeta {
                provider_id: Some("openai".into()),
                model: Some("model-a".into()),
                thinking_level: Some(Some("high".into())),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!bot_saved.contains_key("thinkingLevel"), "a Bot chat never takes a chat level");
}

/// ts: persists only normalized user skill provenance
#[test]
fn persists_only_normalized_user_skill_provenance() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    let append = |message: Value| store.append_message(&chat_id, &message, AppendMeta::default()).unwrap();
    append(json!({ "role": "user", "content": "Review this.",
                   "skill": { "version": 1, "name": "Review", "source": "workspace" } }));
    append(json!({ "role": "assistant", "content": "Done.",
                   "skill": { "version": 1, "name": "Spoofed", "source": "global" } }));
    append(json!({ "role": "user", "content": "Malformed marker.",
                   "skill": { "version": 1, "name": "Bad\nName", "source": "configured" } }));
    let updated = store.get(&chat_id).unwrap().unwrap();
    let messages = messages(&updated);
    assert_eq!(messages[0].get("skill"), Some(&json!({ "version": 1, "name": "Review", "source": "workspace" })));
    assert_eq!(messages[1].get("skill"), None);
    assert_eq!(messages[2].get("skill"), None);
}

/// ts: persists only strict bounded subagent references on assistant messages
#[test]
fn persists_only_strict_bounded_subagent_references_on_assistant_messages() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    let subagents = json!({ "version": 1, "generationId": "generation-1", "runIds": ["run-1"], "total": 1,
                            "completed": 1, "failed": 0, "timedOut": 0, "interrupted": 0 });
    let with = |patch: Value| {
        let mut next = subagents.as_object().unwrap().clone();
        for (key, value) in patch.as_object().unwrap().iter() {
            next.insert(key.clone(), value.clone());
        }
        Value::Object(next)
    };
    let append = |role: &str, content: &str, subagents: Value| {
        store
            .append_message(
                &chat_id,
                &json!({ "role": role, "content": content, "subagents": subagents }),
                AppendMeta::default(),
            )
            .unwrap();
    };
    append("assistant", "Reviewed.", subagents.clone());
    append("user", "A renderer cannot attach child history here.", subagents.clone());
    append("assistant", "Malformed.", with(json!({ "completed": 0 })));
    let private_ids = [
        "sk-abcdefghijklmno",
        "c2stYWJjZGVmZ2hpamtsbW5v",
        "ONVS2YLCMNSGKZTHNBUWU23MNVXG6",
        "run-c2stYWJjZGVmZ2hpamtsbW5v-suffix",
    ];
    for private_id in private_ids {
        append("assistant", "Private generation identifier.", with(json!({ "generationId": private_id })));
        append("assistant", "Private run identifier.", with(json!({ "runIds": [private_id] })));
    }

    let updated = store.get(&chat_id).unwrap().unwrap();
    let messages = messages(&updated);
    assert_eq!(messages[0].get("subagents"), Some(&subagents));
    assert_eq!(messages[1].get("subagents"), None);
    assert_eq!(messages[2].get("subagents"), None);
    for message in &messages[3..] {
        assert_eq!(message.get("subagents"), None);
    }
}

/// ts: persists safe assistant milestones and drops invalid timeline data
#[test]
fn persists_safe_assistant_milestones_and_drops_invalid_timeline_data() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    let step = json!({
        "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "edit_file",
        "label": "Edit file", "status": "completed", "startedAt": 11, "updatedAt": 12, "finishedAt": 12,
        "contentOffset": 0, "lineChanges": { "additions": 7, "deletions": 2 }, "target": "src/index.ts"
    });
    let timeline_with = |step: Value| {
        json!({ "version": 3, "generationId": "generation-1", "status": "completed", "startedAt": 10,
                "finishedAt": 20, "steps": [step] })
    };
    let patched = |key: &str, value: Value| {
        let mut next = step.as_object().unwrap().clone();
        next.insert(key, value);
        Value::Object(next)
    };
    let timeline = timeline_with(step.clone());
    let append = |role: &str, content: &str, timeline: Value| {
        store
            .append_message(
                &chat_id,
                &json!({ "role": role, "content": content, "timeline": timeline }),
                AppendMeta::default(),
            )
            .unwrap();
    };
    append("assistant", "Done.", timeline.clone());
    append(
        "assistant",
        "Unsafe data is ignored.",
        timeline_with(patched("target", "/Users/person/private.txt".into())),
    );
    append("assistant", "Short.", timeline_with(patched("contentOffset", 99.0.into())));
    append("user", "A renderer cannot attach milestones here.", timeline.clone());

    let updated = store.get(&chat_id).unwrap().unwrap();
    let messages = messages(&updated);
    assert_eq!(messages[0].get("timeline"), Some(&timeline));
    assert_eq!(messages[1].get("timeline"), None);
    assert_eq!(messages[2].get("timeline"), None);
    assert_eq!(messages[3].get("timeline"), None);
}

/// rust: an appended message keeps only known fields, whoever the caller is (TS rebuilds `full`
/// from its known-field list, so the Remote host cannot write phone JSON keys into a chat file)
#[test]
fn an_appended_message_keeps_only_known_fields() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "hi", "botId": "evil", "followUp": { "anything": "goes" },
                     "fromLeadChat": true, "inputSource": "voice" }),
            AppendMeta::default(),
        )
        .unwrap();
    // The stored shape is appendMessage's `full`.
    let stored = parse_file(&dir.join(&format!("{chat_id}.json")));
    let stored_message = stored.get("messages").and_then(Value::as_array).unwrap()[0].as_object().unwrap().clone();
    let keys: Vec<_> = stored_message.keys().cloned().collect();
    assert_eq!(keys, ["id", "role", "content", "inputSource", "fromLeadChat", "createdAt"]);
    store
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "ok", "turnStats": { "version": 1, "bogus": true },
                     "instructions": "PRIVATE" }),
            AppendMeta::default(),
        )
        .unwrap();
    let bytes = dir.read(&format!("{chat_id}.json"));
    assert!(!bytes.contains("botId") && !bytes.contains("followUp") && !bytes.contains("PRIVATE"));
    assert!(!bytes.contains("bogus"));
    // A read (and the next append's read-modify-write) rebuilds it in readChat's order, still
    // with only the known fields.
    let updated = store.get(&chat_id).unwrap().unwrap();
    let keys: Vec<_> = messages(&updated)[0].as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["id", "role", "content", "createdAt", "inputSource", "fromLeadChat"]);
}

/// rust: an image whose base64 does not decode is never stored as an empty file; the
/// attachment list is dropped as TS's `safeStoredAttachments` drops it
#[test]
fn a_malformed_image_attachment_is_dropped_not_stored_empty() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    let bad = json!({ "id": "a1", "name": "x.png", "mimeType": "image/png", "kind": "image",
                      "size": 999, "data": "!!!not base64!!!" });
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "look", "attachments": [bad] }),
            AppendMeta::default(),
        )
        .unwrap();
    let bytes = dir.read(&format!("{chat_id}.json"));
    assert!(!bytes.contains("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"));
    let updated = store.get(&chat_id).unwrap().unwrap();
    assert_eq!(messages(&updated)[0].get("attachments"), None);

    // A size that does not match the decoded bytes is refused the same way.
    let lying = json!({ "id": "a2", "name": "x.png", "mimeType": "image/png", "kind": "image",
                        "size": 999, "data": "iVBORw==" });
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "again", "attachments": [lying] }),
            AppendMeta::default(),
        )
        .unwrap();
    let updated = store.get(&chat_id).unwrap().unwrap();
    assert_eq!(messages(&updated)[1].get("attachments"), None);
}

/// ts: quarantines a corrupt index and reconstructs surviving chats during deletion
#[test]
fn quarantines_a_corrupt_index_and_reconstructs_surviving_chats_during_deletion() {
    let dir = Scratch::new("aiden-chat-corrupt-index-remove-");
    let store = store(dir.path());
    let removed = store.create(NewChat { title: Some("Remove me".into()), ..Default::default() }).unwrap();
    let survivor = store.create(NewChat { title: Some("Keep me".into()), ..Default::default() }).unwrap();
    let removed_id = id(&removed);
    let survivor_id = id(&survivor);
    let seen = Arc::new(AtomicUsize::new(0));
    let listener_seen = seen.clone();
    let _sub = store.on_index_changed(move || {
        listener_seen.fetch_add(1, Ordering::SeqCst);
    });

    fs::write(dir.path().join("index.json"), "[{\"id\":\"truncated\"").unwrap();
    store.remove(&removed_id).unwrap();

    assert!(!dir.path().join(format!("{removed_id}.json")).exists());
    let ids: Vec<String> = store.list(None).unwrap().iter().map(id).collect();
    assert_eq!(ids, std::slice::from_ref(&survivor_id));
    assert!(seen.load(Ordering::SeqCst) >= 1, "delete notifies index listeners");

    let names: Vec<String> =
        fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().any(|n| n.starts_with(".index.json.") && n.ends_with(".corrupt")));
    assert!(!names.iter().any(|n| n.ends_with(".chat-delete.tmp") || n.ends_with(".index-write.tmp")));

    let restarted = super::support::store(dir.path());
    let restarted_ids: Vec<String> = restarted.list(None).unwrap().iter().map(id).collect();
    assert_eq!(restarted_ids, [survivor_id]);
}

/// ts: keeps the chat index when payload removal fails operationally
#[test]
fn keeps_the_index_entry_when_removing_a_chat_payload_fails() {
    let dir = Scratch::new("aiden-chat-remove-fails-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat { title: Some("Keep indexed".into()), ..Default::default() }).unwrap());
    let payload = dir.path().join(format!("{chat_id}.json"));
    fs::remove_file(&payload).unwrap();
    fs::create_dir(&payload).unwrap();

    assert!(store.remove(&chat_id).is_err());
    assert!(payload.is_dir());
    let index = parse_file(&dir.path().join("index.json"));
    let has_entry = index.as_array().unwrap().iter().any(|e| e.get("id").and_then(Value::as_str) == Some(&chat_id));
    assert!(has_entry);
}

/// ts: rejects a traversal-shaped chat id before removing any payload
#[test]
fn rejects_a_traversal_shaped_chat_id_before_removing_any_payload() {
    let dir = Scratch::new("aiden-chat-remove-traversal-");
    let store = store(dir.path());
    let err = store.remove("../outside").unwrap_err();
    assert!(err.to_string().contains("Invalid chat id"), "got {err}");
}

/// ts: moves an empty chat between workspace lists
#[test]
fn moves_an_empty_chat_between_workspace_lists() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat = store.create(NewChat { workspace_id: Some("first".into()), ..Default::default() }).unwrap();
    let chat_id = id(&chat);

    let moved = store.move_empty_chat_to_workspace(&chat_id, "second").unwrap();

    assert_eq!(str_of(&moved, "workspaceId"), Some("second"));
    assert!(store.list(Some("first")).unwrap().is_empty());
    assert_eq!(store.list(Some("second")).unwrap().iter().map(id).collect::<Vec<_>>(), [chat_id]);
}

/// ts: assistant persistence fails closed when its generation workspace is stale
#[test]
fn assistant_persistence_fails_closed_when_its_generation_workspace_is_stale() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat = store.create(NewChat { workspace_id: Some("first".into()), ..Default::default() }).unwrap();
    let chat_id = id(&chat);
    store.move_empty_chat_to_workspace(&chat_id, "second").unwrap();

    let error = store
        .append_message(
            &chat_id,
            &assistant("stale workspace result"),
            AppendMeta { expected_workspace_id: Some("first".into()), ..Default::default() },
        )
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("workspace changed"), "{error}");

    let current = store.get(&chat_id).unwrap().unwrap();
    assert_eq!(str_of(&current, "workspaceId"), Some("second"));
    assert!(messages(&current).is_empty());
}

/// ts: does not move a chat after its conversation has started
#[test]
fn does_not_move_a_chat_after_its_conversation_has_started() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat = store.create(NewChat { workspace_id: Some("first".into()), ..Default::default() }).unwrap();
    let chat_id = id(&chat);
    store.append_message(&chat_id, &user("Keep this chat here"), AppendMeta::default()).unwrap();

    let error = store.move_empty_chat_to_workspace(&chat_id, "second").unwrap_err();
    assert!(error.to_string().contains("Only a new chat can change workspaces"), "{error}");
    assert_eq!(str_of(&store.get(&chat_id).unwrap().unwrap(), "workspaceId"), Some("first"));
}

/// ts: persists a per-chat Computer Use grant without reordering the chat index
#[test]
fn persists_a_per_chat_computer_use_grant_without_reordering_the_chat_index() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let older = store.create(NewChat { title: Some("Older".into()), ..Default::default() }).unwrap();
    let newer = store.create(NewChat { title: Some("Newer".into()), ..Default::default() }).unwrap();
    let (older_id, newer_id) = (id(&older), id(&newer));

    let allowed = store.set_computer_use_allowed(&older_id, true).unwrap();
    assert_eq!(allowed.get("computerUseAllowed"), Some(&Value::Bool(true)));
    assert_eq!(store.get(&older_id).unwrap().unwrap().get("computerUseAllowed"), Some(&Value::Bool(true)));
    assert_eq!(store.get(&newer_id).unwrap().unwrap().get("computerUseAllowed"), None);
    assert_eq!(store.list(None).unwrap().iter().map(id).collect::<Vec<_>>(), [newer_id.clone(), older_id.clone()]);

    store.set_computer_use_allowed(&older_id, false).unwrap();
    assert_eq!(store.get(&older_id).unwrap().unwrap().get("computerUseAllowed"), None);
}

/// ts: a Computer Use continue marker survives reopening the store until cleared
#[test]
fn a_computer_use_continue_marker_survives_reopening_the_store_until_cleared() {
    let dir = Scratch::new("aiden-chat-store-");
    let first = store(dir.path());
    let chat_id = id(&first.create(NewChat { title: Some("Waiting on setup".into()), ..Default::default() }).unwrap());
    first.append_message(&chat_id, &user("Open Notes"), AppendMeta::default()).unwrap();

    let marked = first.set_computer_use_pending_continue(&chat_id, true).unwrap();
    assert_eq!(marked.get("computerUsePendingContinue"), Some(&Value::Bool(true)));

    // A fresh store over the same directory stands in for relaunching Aiden.
    let reopened = crate::support::store(dir.path());
    let restored = reopened.get(&chat_id).unwrap().unwrap();
    assert_eq!(restored.get("computerUsePendingContinue"), Some(&Value::Bool(true)));
    assert_eq!(messages(&restored).len(), 1);

    let cleared = reopened.set_computer_use_pending_continue(&chat_id, false).unwrap();
    assert_eq!(cleared.get("computerUsePendingContinue"), None);
    assert_eq!(
        crate::support::store(dir.path()).get(&chat_id).unwrap().unwrap().get("computerUsePendingContinue"),
        None
    );
}

/// ts: Computer Use access setters reject a missing chat
#[test]
fn computer_use_access_setters_reject_a_missing_chat() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let error = store.set_computer_use_pending_continue("missing-chat", false).unwrap_err();
    assert!(error.to_string().to_lowercase().contains("not found"), "{error}");
    let error = store.set_computer_use_allowed("missing-chat", true).unwrap_err();
    assert!(error.to_string().to_lowercase().contains("not found"), "{error}");
}

/// ts: Bot model authority changes durably without changing history or activity time
#[test]
fn bot_model_authority_changes_durably_without_changing_history_or_activity_time() {
    let dir = Scratch::new("aiden-bot-model-store-");
    let first = store(dir.path());
    let chat = first
        .create(NewChat {
            bot_id: Some("bot:model-owner".into()),
            provider_id: Some("provider:old".into()),
            model: Some("model:old".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    first.append_message(&chat_id, &assistant("Welcome"), AppendMeta::default()).unwrap();
    let before = first.append_message(&chat_id, &user("Keep this conversation"), AppendMeta::default()).unwrap();

    let check = |current: &Object| {
        assert_eq!(str_of(current, "botId"), Some("bot:model-owner"));
        Ok(())
    };
    let changed = first.set_bot_model_selection(&chat_id, "provider:new", "model:new", &check).unwrap();
    assert_eq!(changed.get("updatedAt"), before.get("updatedAt"));
    assert_eq!(messages(&changed), messages(&before));

    let restarted = crate::support::store(dir.path());
    let restored = restarted.get(&chat_id).unwrap().unwrap();
    assert_eq!(str_of(&restored, "providerId"), Some("provider:new"));
    assert_eq!(str_of(&restored, "model"), Some("model:new"));
    assert_eq!(messages(&restored), messages(&before));
}

/// ts: design mode persists per chat across a restart without reordering it
#[test]
fn design_mode_persists_per_chat_across_a_restart_without_reordering_it() {
    let dir = Scratch::new("aiden-design-mode-store-");
    let first = store(dir.path());
    let chat = first
        .create(NewChat {
            workspace_id: Some("workspace-1".into()),
            title: Some("Landing hero".into()),
            ..Default::default()
        })
        .unwrap();
    let other = first
        .create(NewChat {
            workspace_id: Some("workspace-1".into()),
            title: Some("Pricing".into()),
            ..Default::default()
        })
        .unwrap();
    let (chat_id, other_id) = (id(&chat), id(&other));

    let on = first.set_design_mode(&chat_id, true, &|_| Ok(())).unwrap();
    assert_eq!(on.get("designMode"), Some(&Value::Bool(true)));
    assert_eq!(on.get("updatedAt"), chat.get("updatedAt"));

    let restarted = crate::support::store(dir.path());
    assert_eq!(restarted.get(&chat_id).unwrap().unwrap().get("designMode"), Some(&Value::Bool(true)));
    let metas = restarted.list(None).unwrap();
    assert_eq!(
        metas.iter().find(|m| str_of(m, "id") == Some(&chat_id)).unwrap().get("designMode"),
        Some(&Value::Bool(true))
    );
    assert!(!metas.iter().find(|m| str_of(m, "id") == Some(&other_id)).unwrap().contains_key("designMode"));
    assert!(!restarted.get(&other_id).unwrap().unwrap().contains_key("designMode"));

    let off = restarted.set_design_mode(&chat_id, false, &|_| Ok(())).unwrap();
    assert!(!off.contains_key("designMode"));
    let again = crate::support::store(dir.path());
    assert!(!again.get(&chat_id).unwrap().unwrap().contains_key("designMode"));
    assert!(
        !again
            .list(None)
            .unwrap()
            .iter()
            .find(|m| str_of(m, "id") == Some(&chat_id))
            .unwrap()
            .contains_key("designMode")
    );
}

/// ts: repeating a design mode change leaves the chat untouched
#[test]
fn repeating_a_design_mode_change_leaves_the_chat_untouched() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id =
        id(&store.create(NewChat { workspace_id: Some("workspace-1".into()), ..Default::default() }).unwrap());
    let first = store.set_design_mode(&chat_id, true, &|_| Ok(())).unwrap();
    let revision = store.list(None).unwrap()[0].get("summaryRevision").cloned();
    let second = store.set_design_mode(&chat_id, true, &|_| Ok(())).unwrap();
    assert_eq!(second.get("updatedAt"), first.get("updatedAt"));
    assert_eq!(store.list(None).unwrap()[0].get("summaryRevision").cloned(), revision);
    let cleared = store.set_design_mode(&chat_id, false, &|_| Ok(())).unwrap();
    let cleared_again = store.set_design_mode(&chat_id, false, &|_| Ok(())).unwrap();
    assert_eq!(cleared_again.get("updatedAt"), cleared.get("updatedAt"));
}

/// ts: a fork or copy of a design-mode chat starts in the normal layout
#[test]
fn a_fork_or_copy_of_a_design_mode_chat_starts_in_the_normal_layout() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id =
        id(&store.create(NewChat { workspace_id: Some("workspace-1".into()), ..Default::default() }).unwrap());
    store.append_message(&chat_id, &user("Make a pricing page"), AppendMeta::default()).unwrap();
    let saved = store.append_message(&chat_id, &assistant("Here are three."), AppendMeta::default()).unwrap();
    store.set_design_mode(&chat_id, true, &|_| Ok(())).unwrap();
    let assistant_id = messages(&saved)[1].get("id").and_then(Value::as_str).unwrap().to_owned();
    let forked = store.copy_visible_history(&chat_id, "workspace-1", Some((&assistant_id, "after"))).unwrap();
    assert!(!forked.contains_key("designMode"));
    assert!(!store.get(&id(&forked)).unwrap().unwrap().contains_key("designMode"));
    assert_eq!(store.get(&chat_id).unwrap().unwrap().get("designMode"), Some(&Value::Bool(true)));
}

/// ts: design mode is refused for Bot, Assistant and feature-owned chats
#[test]
fn design_mode_is_refused_for_bot_assistant_and_feature_owned_chats() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let bot = id(&store.create(NewChat { bot_id: Some("bot:designer".into()), ..Default::default() }).unwrap());
    let assistant_id =
        id(&store.create(NewChat { workspace_id: Some("assistant".into()), ..Default::default() }).unwrap());
    let owner = json!({ "kind": "design-project", "projectId": "project-1" });
    let owned = id(&store.create(NewChat { owner: Some(owner), ..Default::default() }).unwrap());
    for chat_id in [bot, assistant_id, owned] {
        let error = store.set_design_mode(&chat_id, true, &|_| Ok(())).unwrap_err();
        assert!(error.to_string().contains("Design mode is available in project chats only"), "{error}");
        assert!(!store.get(&chat_id).unwrap().unwrap().contains_key("designMode"));
    }
    let error = store.set_design_mode("missing-chat", true, &|_| Ok(())).unwrap_err();
    assert!(error.to_string().to_lowercase().contains("not found"), "{error}");
}

/// ts: a design mode change and a rename on the same chat both survive
#[test]
fn a_design_mode_change_and_a_rename_on_the_same_chat_both_survive() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chat_id = id(&store
        .create(NewChat { workspace_id: Some("workspace-1".into()), title: Some("Draft".into()), ..Default::default() })
        .unwrap());
    std::thread::scope(|s| {
        s.spawn(|| store.rename(&chat_id, "Landing hero", None).unwrap());
        s.spawn(|| store.set_design_mode(&chat_id, true, &|_| Ok(())).unwrap());
    });
    let saved = store.get(&chat_id).unwrap().unwrap();
    assert_eq!(str_of(&saved, "title"), Some("Landing hero"));
    assert_eq!(saved.get("designMode"), Some(&Value::Bool(true)));
}

/// ts: a stored design mode value other than true reads as off
#[test]
fn a_stored_design_mode_value_other_than_true_reads_as_off() {
    let dir = Scratch::new("aiden-design-mode-garbled-");
    let store = store(dir.path());
    let chat_id =
        id(&store.create(NewChat { workspace_id: Some("workspace-1".into()), ..Default::default() }).unwrap());
    let file = dir.join(&format!("{chat_id}.json"));
    let mut payload = parse_file(&file);
    payload.as_object_mut().unwrap().insert("designMode", "yes".into());
    fs::write(&file, aiden_json::to_string(&payload)).unwrap();
    let restarted = crate::support::store(dir.path());
    let restored = restarted.get(&chat_id).unwrap().unwrap();
    assert!(!restored.contains_key("designMode"));
}

/// ts: loads legacy Azure chat identities through the renamed native provider
#[test]
fn loads_legacy_azure_chat_identities_through_the_renamed_native_provider() {
    let dir = Scratch::new("aiden-chat-google-migration-");
    let chat = json!({
        "id": "legacy-chat", "title": "Legacy Gemini", "workspaceId": "default",
        "providerId": "azure-openai-responses", "model": "deployment", "createdAt": 10, "updatedAt": 20,
        "messages": []
    });
    dir.write("index.json", &aiden_json::to_string(&json!([chat.clone()])));
    dir.write("legacy-chat.json", &aiden_json::to_string(&chat));
    let store = store(dir.path());
    assert_eq!(str_of(&store.list(None).unwrap()[0], "providerId"), Some("azure"));
    assert_eq!(store.get("legacy-chat").unwrap().as_ref().and_then(|c| str_of(c, "providerId")), Some("azure"));
}

/// ts: persists a protected custom alias for historical chats
#[test]
fn persists_a_protected_custom_alias_for_historical_chats() {
    let dir = Scratch::new("aiden-chat-provider-alias-");
    let chat = json!({
        "id": "legacy-openai-chat", "title": "Work gateway", "workspaceId": "default",
        "providerId": "openai", "model": "work-model", "createdAt": 10, "updatedAt": 20, "messages": []
    });
    dir.write("index.json", &aiden_json::to_string(&json!([chat.clone()])));
    dir.write("legacy-openai-chat.json", &aiden_json::to_string(&chat));
    let store = Arc::new(ChatStore::new(
        dir.path(),
        ChatStoreOptions {
            resolve_provider_id: Some(Arc::new(|provider: Option<&str>| {
                Some(
                    if provider == Some("openai") { "custom:openai-legacy" } else { provider.unwrap_or_default() }
                        .to_owned(),
                )
            })),
            ..Default::default()
        },
    ));

    assert_eq!(str_of(&store.list(None).unwrap()[0], "providerId"), Some("custom:openai-legacy"));
    assert_eq!(
        store.get("legacy-openai-chat").unwrap().unwrap().get("providerId").and_then(Value::as_str),
        Some("custom:openai-legacy")
    );
    let index = parse_file(&dir.join("index.json"));
    assert_eq!(index.as_array().unwrap()[0].get("providerId").and_then(Value::as_str), Some("custom:openai-legacy"));
    let stored = parse_file(&dir.join("legacy-openai-chat.json"));
    assert_eq!(stored.get("providerId").and_then(Value::as_str), Some("custom:openai-legacy"));
}

/// ts: feature-owned chats leave regular listings but stay in the full index across a restart
#[test]
fn feature_owned_chats_leave_regular_listings_but_stay_in_the_full_index_across_a_restart() {
    let dir = Scratch::new("aiden-chat-store-owner-");
    let owner = json!({ "kind": "design-project", "projectId": "project-1" });
    let store = store(dir.path());
    let regular = store.create(NewChat { workspace_id: Some("default".into()), ..Default::default() }).unwrap();
    let assistant_chat =
        store.create(NewChat { workspace_id: Some("assistant".into()), ..Default::default() }).unwrap();
    // No workspace: an owned chat lands in "default", which is exactly where a leak would show.
    let owned = store.create(NewChat { owner: Some(owner.clone()), ..Default::default() }).unwrap();
    let (regular_id, assistant_id, owned_id) = (id(&regular), id(&assistant_chat), id(&owned));

    let mut listed: Vec<String> = store.list_regular(None).unwrap().iter().map(id).collect();
    listed.sort();
    let mut expected = vec![regular_id.clone(), assistant_id.clone()];
    expected.sort();
    assert_eq!(listed, expected);
    assert_eq!(store.list_regular(Some("default")).unwrap().iter().map(id).collect::<Vec<_>>(), [regular_id.as_str()]);

    let restarted = crate::support::store(dir.path());
    let mut all: Vec<String> = restarted.list(None).unwrap().iter().map(id).collect();
    all.sort();
    let mut expected_all = vec![regular_id.clone(), assistant_id, owned_id.clone()];
    expected_all.sort();
    assert_eq!(all, expected_all);
    assert_eq!(
        restarted
            .list_summary_metadata()
            .unwrap()
            .into_iter()
            .find(|m| str_of(m, "id") == Some(&owned_id))
            .unwrap()
            .get("owner"),
        Some(&owner)
    );
    assert_eq!(restarted.get(&owned_id).unwrap().unwrap().get("owner"), Some(&owner));
    assert_eq!(restarted.list_regular(Some("default")).unwrap().iter().map(id).collect::<Vec<_>>(), [regular_id]);
}

/// ts: an owner is main-only, exclusive with Bots, and never copied
#[test]
fn an_owner_is_main_only_exclusive_with_bots_and_never_copied() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let owner = json!({ "kind": "design-project", "projectId": "project-1" });
    let error = store
        .create(NewChat { bot_id: Some("bot-1".into()), owner: Some(owner.clone()), ..Default::default() })
        .unwrap_err();
    assert!(error.to_string().contains("Invalid chat owner"), "{error}");
    let error = store
        .create(NewChat {
            owner: Some(json!({ "kind": "design-project", "projectId": "../escape" })),
            ..Default::default()
        })
        .unwrap_err();
    assert!(error.to_string().contains("Invalid chat owner"), "{error}");
    let owned = store.create(NewChat { owner: Some(owner), ..Default::default() }).unwrap();
    store.append_message(&id(&owned), &user("A pricing page"), AppendMeta::default()).unwrap();
    let error = store.copy_visible_history(&id(&owned), "default", None).unwrap_err();
    assert!(error.to_string().contains("belongs to another Aiden feature"), "{error}");
    assert_eq!(store.list(None).unwrap().len(), 1);
}

/// ts: renderer-authored appends cannot write into a feature-owned conversation
#[test]
fn renderer_authored_appends_cannot_write_into_a_feature_owned_conversation() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let owned = id(&store
        .create(NewChat {
            owner: Some(json!({ "kind": "design-project", "projectId": "project-1" })),
            ..Default::default()
        })
        .unwrap());
    let regular = id(&store.create(NewChat { workspace_id: Some("default".into()), ..Default::default() }).unwrap());
    let error = store
        .append_message(
            &owned,
            &user("steer the design"),
            AppendMeta { reject_feature_owned: true, ..Default::default() },
        )
        .unwrap_err();
    assert!(error.to_string().contains("belongs to another Aiden feature"), "{error}");
    assert!(messages(&store.get(&owned).unwrap().unwrap()).is_empty());
    // The main-owned design run still writes its own turns.
    store.append_message(&owned, &user("Explore a pricing page"), AppendMeta::default()).unwrap();
    assert_eq!(messages(&store.get(&owned).unwrap().unwrap()).len(), 1);
    store
        .append_message(&regular, &user("hello"), AppendMeta { reject_feature_owned: true, ..Default::default() })
        .unwrap();
    assert_eq!(messages(&store.get(&regular).unwrap().unwrap()).len(), 1);
}

/// ts: assistant turn stats survive restart and reach the renderer; malformed or misplaced stats do not
#[test]
fn assistant_turn_stats_survive_restart_and_reach_the_renderer_malformed_or_misplaced_stats_do_not() {
    let dir = Scratch::new("aiden-chat-store-turn-stats-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    let turn_stats = json!({
        "version": 1, "startedAt": 10_000, "finishedAt": 22_400,
        "usage": { "input": 1_200, "output": 830, "cacheRead": 11_200, "cacheWrite": 0, "total": 13_230, "requests": 2 }
    });
    store
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "Answer.", "turnStats": turn_stats.clone() }),
            AppendMeta::default(),
        )
        .unwrap();
    let mut skewed = turn_stats.clone();
    skewed.as_object_mut().unwrap().insert("finishedAt", 5.into());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "Clock skew.", "turnStats": skewed }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Spoofed.", "turnStats": turn_stats.clone() }),
            AppendMeta::default(),
        )
        .unwrap();

    let restarted = crate::support::store(dir.path());
    let loaded = restarted.get(&chat_id).unwrap().unwrap();
    let messages = messages(&loaded);
    assert_eq!(messages[0].get("turnStats"), Some(&turn_stats));
    assert_eq!(messages[1].get("turnStats"), None);
    assert_eq!(messages[2].get("turnStats"), None);
    assert_eq!(
        aiden_chats::chat_for_renderer(&loaded).get("messages").unwrap().as_array().unwrap()[0].get("turnStats"),
        Some(&turn_stats)
    );
}

/// ts: follow-up notices survive a restart on user messages only, in their exact shape
#[test]
fn follow_up_notices_survive_a_restart_on_user_messages_only_in_their_exact_shape() {
    let dir = Scratch::new("aiden-chat-notice-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    let notice = json!({ "version": 1, "source": "background_job", "tone": "failure", "title": "Background job ended", "summary": "npm run dev · exit code 1" });
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "[Aiden follow-up: background job]\n…", "notice": notice.clone() }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "Looking.", "notice": notice.clone() }),
            AppendMeta::default(),
        )
        .unwrap();
    let mut spoofed = notice.clone();
    spoofed.as_object_mut().unwrap().insert("onClick", "run".into());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Spoofed card.", "notice": spoofed }),
            AppendMeta::default(),
        )
        .unwrap();

    let loaded = crate::support::store(dir.path()).get(&chat_id).unwrap().unwrap();
    let messages = messages(&loaded);
    assert_eq!(messages[0].get("notice"), Some(&notice));
    assert_eq!(messages[1].get("notice"), None, "assistant messages never carry a notice");
    assert_eq!(messages[2].get("notice"), None, "an unknown shape is dropped");
    assert_eq!(
        aiden_chats::chat_for_renderer(&loaded).get("messages").unwrap().as_array().unwrap()[0].get("notice"),
        Some(&notice)
    );
}

/// ts: the By voice marker survives a restart on user messages only
#[test]
fn the_by_voice_marker_survives_a_restart_on_user_messages_only() {
    let dir = Scratch::new("aiden-chat-voice-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Check the reset page too.", "inputSource": "voice" }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "On it.", "inputSource": "voice" }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Thanks.", "inputSource": "dictation" }),
            AppendMeta::default(),
        )
        .unwrap();

    let loaded = crate::support::store(dir.path()).get(&chat_id).unwrap().unwrap();
    let loaded_messages = messages(&loaded);
    let sources: Vec<Option<&str>> =
        loaded_messages.iter().map(|m| m.get("inputSource").and_then(Value::as_str)).collect();
    assert_eq!(sources, [Some("voice"), None, None], "only a user message keeps the marker, and only the known value");
    assert_eq!(
        aiden_chats::chat_for_renderer(&loaded).get("messages").unwrap().as_array().unwrap()[0]
            .get("inputSource")
            .and_then(Value::as_str),
        Some("voice")
    );
}

/// ts: the From-the-lead-chat marker survives a restart on plain user messages only
#[test]
fn the_from_the_lead_chat_marker_survives_a_restart_on_plain_user_messages_only() {
    let dir = Scratch::new("aiden-chat-lead-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Run the tests.", "fromLeadChat": true }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "On it.", "fromLeadChat": true }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Also lint.", "fromLeadChat": "yes" }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(&chat_id, &json!({ "role": "user", "content": "Typed by the person." }), AppendMeta::default())
        .unwrap();

    let loaded = crate::support::store(dir.path()).get(&chat_id).unwrap().unwrap();
    let loaded_messages = messages(&loaded);
    let markers: Vec<Option<bool>> =
        loaded_messages.iter().map(|m| m.get("fromLeadChat").and_then(Value::as_bool)).collect();
    assert_eq!(
        markers,
        [Some(true), None, None, None],
        "only a user message keeps the marker, and only the exact value"
    );
    assert_eq!(
        aiden_chats::chat_for_renderer(&loaded).get("messages").unwrap().as_array().unwrap()[0].get("fromLeadChat"),
        Some(&Value::Bool(true))
    );
}

/// ts: getMeta answers from the index without reading the chat's transcript
#[test]
fn get_meta_answers_from_the_index_without_reading_the_chats_transcript() {
    let dir = Scratch::new("aiden-chat-meta-");
    let seeding = store(dir.path());
    let chat = seeding
        .create(NewChat {
            workspace_id: Some("workspace-1".into()),
            title: Some("Landing hero".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    seeding.set_design_mode(&chat_id, true, &|_| Ok(())).unwrap();

    let transcript_reads: Arc<Mutex<Vec<String>>> = Arc::default();
    let reads = transcript_reads.clone();
    let watched = format!("{chat_id}.json");
    let store = Arc::new(ChatStore::new(
        dir.path(),
        ChatStoreOptions {
            io: Some(Arc::new(crate::support::Hooks {
                on_read: Some(Box::new(move |target| {
                    if target.file_name().is_some_and(|name| name == watched.as_str()) {
                        reads.lock().unwrap().push(target.display().to_string());
                    }
                })),
                ..Default::default()
            })),
            ..Default::default()
        },
    ));
    // Opening the store verifies the index against its payloads once; per-chat reads come after.
    store.list(None).unwrap();
    transcript_reads.lock().unwrap().clear();
    let meta = store.get_meta(&chat_id).unwrap().unwrap();
    assert_eq!(str_of(&meta, "id"), Some(chat_id.as_str()));
    assert_eq!(str_of(&meta, "workspaceId"), Some("workspace-1"));
    assert_eq!(meta.get("designMode"), Some(&Value::Bool(true)));
    assert_eq!(str_of(&meta, "title"), Some("Landing hero"));
    assert!(transcript_reads.lock().unwrap().is_empty());
    store.get(&chat_id).unwrap();
    assert!(!transcript_reads.lock().unwrap().is_empty(), "a full read does open the transcript");

    assert_eq!(store.get_meta("no-such-chat").unwrap(), None);
    store.set_design_mode(&chat_id, false, &|_| Ok(())).unwrap();
    assert!(!store.get_meta(&chat_id).unwrap().unwrap().contains_key("designMode"));
}

/// ts: an in-chat task run on another model leaves the chat's own model unchanged
#[test]
fn an_in_chat_task_run_on_another_model_leaves_the_chats_own_model_unchanged() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let chosen = id(&store
        .create(NewChat {
            workspace_id: Some("workspace".into()),
            provider_id: Some("person-provider".into()),
            model: Some("person-model".into()),
            ..Default::default()
        })
        .unwrap());
    let unset = id(&store.create(NewChat { workspace_id: Some("workspace".into()), ..Default::default() }).unwrap());
    for chat_id in [&chosen, &unset] {
        // What a scheduled run saves in the chat it was made in: its notice prompt,
        // guidance the person queued while it ran, and the answer.
        store
            .append_message(
                chat_id,
                &user("Scheduled task prompt"),
                AppendMeta { expected_workspace_id: Some("workspace".into()), ..Default::default() },
            )
            .unwrap();
        store
            .append_message(
                chat_id,
                &json!({ "role": "user", "content": "Queued guidance", "model": "task-model" }),
                AppendMeta { expected_workspace_id: Some("workspace".into()), ..Default::default() },
            )
            .unwrap();
        store
            .append_message(
                chat_id,
                &json!({ "role": "assistant", "content": "Task answer", "model": "task-model" }),
                AppendMeta { expected_workspace_id: Some("workspace".into()), ..Default::default() },
            )
            .unwrap();
    }
    let after_chosen = store.get(&chosen).unwrap().unwrap();
    assert_eq!(str_of(&after_chosen, "providerId"), Some("person-provider"));
    assert_eq!(str_of(&after_chosen, "model"), Some("person-model"));
    let after_unset = store.get(&unset).unwrap().unwrap();
    assert_eq!(after_unset.get("providerId"), None);
    assert_eq!(after_unset.get("model"), None);
    // The answer still says which model wrote it.
    assert_eq!(messages(&after_chosen).last().unwrap().get("model").and_then(Value::as_str), Some("task-model"));

    // An ordinary turn keeps the chat on the model it answered with.
    store
        .append_message(
            &chosen,
            &assistant("Chat answer"),
            AppendMeta {
                provider_id: Some("other-provider".into()),
                model: Some("other-model".into()),
                expected_workspace_id: Some("workspace".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(str_of(&store.get(&chosen).unwrap().unwrap(), "model"), Some("other-model"));
}

/// ts: persists canonical Pi assistant provenance across restart without crossing the visible-copy boundary
#[test]
fn persists_canonical_pi_assistant_provenance_across_restart_without_crossing_the_visible_copy_boundary() {
    let dir = Scratch::new("aiden-chat-pi-provenance-");
    let first = store(dir.path());
    let chat = first
        .create(NewChat { provider_id: Some("google".into()), model: Some("new-model".into()), ..Default::default() })
        .unwrap();
    let chat_id = id(&chat);
    first.append_message(&chat_id, &user("Remember provider history"), AppendMeta::default()).unwrap();
    let saved = first
        .append_message(
            &chat_id,
            &json!({
                "role": "assistant", "content": "Historical answer", "model": "claude-old",
                "reasoning": "Historical reasoning",
                "pi": {
                    "role": "assistant",
                    "content": [
                        { "type": "thinking", "thinking": "Historical reasoning" },
                        { "type": "text", "text": "Historical answer" }
                    ],
                    "api": "anthropic-messages", "provider": "anthropic", "model": "claude-old",
                    "responseId": "response-old",
                    "usage": { "input": 8, "output": 4, "cacheRead": 1, "cacheWrite": 2, "cacheWrite1h": 1,
                               "totalTokens": 15,
                               "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 } },
                    "stopReason": "stop", "timestamp": 20
                }
            }),
            AppendMeta::default(),
        )
        .unwrap();
    let assistant_id = messages(&saved)[1].get("id").and_then(Value::as_str).unwrap().to_owned();

    let restarted = crate::support::store(dir.path());
    let restored = restarted.get(&chat_id).unwrap().unwrap();
    let restored_messages = messages(&restored);
    let pi = restored_messages[1].get("pi").unwrap();
    assert_eq!(pi.get("provider").and_then(Value::as_str), Some("anthropic"));
    assert_eq!(pi.get("api").and_then(Value::as_str), Some("anthropic-messages"));
    assert_eq!(pi.get("responseId").and_then(Value::as_str), Some("response-old"));
    let copied = restarted.copy_visible_history(&chat_id, "default", Some((&assistant_id, "after"))).unwrap();
    assert_eq!(messages(&copied)[1].get("pi"), None);
    assert_eq!(messages(&copied)[1].get("reasoning"), None);
}

/// ts: canonicalizes privacy-safe provider failure metadata across restart and IPC projection
#[test]
fn canonicalizes_privacy_safe_provider_failure_metadata_across_restart_and_ipc_projection() {
    let dir = Scratch::new("aiden-chat-provider-failure-");
    let first = store(dir.path());
    let chat_id = id(&first.create(NewChat::default()).unwrap());
    let private_canary = "PRIVATE_PROVIDER_FAILURE_b830";
    first
        .append_message(
            &chat_id,
            &json!({
                "role": "assistant", "content": "Saved partial",
                "providerFailure": { "version": 1, "category": "network", "attempts": 2, "retryExhausted": true,
                                     "rawError": private_canary }
            }),
            AppendMeta::default(),
        )
        .unwrap();

    let restarted = crate::support::store(dir.path());
    let restored = restarted.get(&chat_id).unwrap().unwrap();
    let expected = json!({ "version": 1, "category": "network", "attempts": 2, "retryExhausted": true });
    assert_eq!(messages(&restored)[0].get("providerFailure"), Some(&expected));
    let projected = aiden_chats::chat_for_renderer(&restored);
    assert!(!aiden_json::to_string(&Value::Object(projected.clone())).contains(private_canary));
    assert_eq!(projected.get("messages").unwrap().as_array().unwrap()[0].get("providerFailure"), Some(&expected));
    let mut injected_message = messages(&restored)[0].clone();
    let mut failure = injected_message.get("providerFailure").unwrap().as_object().unwrap().clone();
    failure.insert("rawError", private_canary.into());
    injected_message.as_object_mut().unwrap().insert("providerFailure", Value::Object(failure));
    let mut injected = restored.clone();
    injected.insert("messages", json!([injected_message]));
    let injected_projection = aiden_chats::chat_for_renderer(&injected);
    assert!(!aiden_json::to_string(&Value::Object(injected_projection)).contains(private_canary));
}

/// ts: index observers see each committed summary change and stop after unsubscribing
#[test]
fn index_observers_see_each_committed_summary_change_and_stop_after_unsubscribing() {
    let dir = Scratch::new("aiden-chat-store-");
    let store = store(dir.path());
    let observed: Arc<Mutex<Vec<Vec<Option<String>>>>> = Arc::default();
    let sink = observed.clone();
    let listener_store = Arc::downgrade(&store);
    let subscription = store.on_index_changed(move || {
        if let Some(store) = listener_store.upgrade() {
            let titles = store
                .list_summary_metadata()
                .unwrap()
                .iter()
                .map(|m| str_of(m, "title").map(str::to_owned))
                .collect::<Vec<_>>();
            sink.lock().unwrap().push(titles);
        }
    });

    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store.rename(&chat_id, "Remote feed title", None).unwrap();
    let after_rename = observed.lock().unwrap().len();
    assert!(after_rename >= 2, "create and rename each notify");
    assert_eq!(observed.lock().unwrap()[after_rename - 1], [Some("Remote feed title".to_owned())]);

    store.remove(&chat_id).unwrap();
    let after_remove = observed.lock().unwrap().len();
    assert!(after_remove > after_rename, "delete notifies");
    assert!(observed.lock().unwrap()[after_remove - 1].is_empty());

    subscription.unsubscribe();
    let before_quiet = observed.lock().unwrap().len();
    store.create(NewChat::default()).unwrap();
    assert_eq!(observed.lock().unwrap().len(), before_quiet);
}

/// ts: appending to one chat reads only that chat's payload once the index is verified
#[test]
fn appending_to_one_chat_reads_only_that_chats_payload_once_the_index_is_verified() {
    let dir = Scratch::new("aiden-chat-read-amplification-");
    let reads: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = reads.clone();
    let store = Arc::new(ChatStore::new(
        dir.path(),
        ChatStoreOptions {
            io: Some(Arc::new(crate::support::Hooks {
                on_read: Some(Box::new(move |target| {
                    sink.lock().unwrap().push(target.file_name().unwrap().to_string_lossy().into_owned());
                })),
                ..Default::default()
            })),
            ..Default::default()
        },
    ));
    let mut chats = Vec::new();
    for index in 0..6 {
        chats.push(id(&store.create(NewChat { title: Some(format!("Chat {index}")), ..Default::default() }).unwrap()));
    }
    store.list(None).unwrap();

    reads.lock().unwrap().clear();
    store.append_message(&chats[2], &user("only me"), AppendMeta::default()).unwrap();
    let listed = store.list(None).unwrap();

    assert_eq!(*reads.lock().unwrap(), [format!("{}.json", chats[2])]);
    assert_eq!(str_of(&listed[0], "id"), Some(chats[2].as_str()));
    assert_eq!(str_of(&listed[0], "preview"), Some("only me"));
    assert_eq!(listed.len(), 6);
}

/// ts: drops a timeline injected into a stored non-assistant message
#[test]
fn drops_a_timeline_injected_into_a_stored_non_assistant_message() {
    let dir = Scratch::new("aiden-chat-store-tampered-");
    let store = store(dir.path());
    let chat = store.create(NewChat::default()).unwrap();
    let timeline = json!({
        "version": 3,
        "generationId": "generation-1",
        "status": "completed",
        "startedAt": 10,
        "finishedAt": 20,
        "steps": [],
    });
    let mut tampered = chat.clone();
    tampered.insert(
        "messages",
        json!([{
            "id": "tampered-user",
            "role": "user",
            "content": "Hello",
            "createdAt": 10,
            "timeline": timeline,
            "instructions": "PRIVATE INSTRUCTIONS",
            "path": "/private/SKILL.md",
            "skill": { "version": 1, "name": "Review", "source": "workspace", "invocationId": "private" },
            "attachments": [{
                "id": "attachment-1",
                "name": "note.txt",
                "mimeType": "text/plain",
                "kind": "text",
                "size": 4,
                "text": "note",
                "path": "/private/note.txt",
                "instructions": "PRIVATE ATTACHMENT FIELD",
            }],
        }]),
    );
    dir.write(&format!("{}.json", id(&chat)), &aiden_json::to_string(&Value::Object(tampered)));

    let loaded = store.get(&id(&chat)).unwrap().unwrap();
    let loaded = messages(&loaded)[0].as_object().unwrap().clone();
    assert_eq!(loaded.get("timeline"), None);
    assert_eq!(loaded.get("skill"), None);
    assert!(!loaded.contains_key("instructions"));
    assert!(!loaded.contains_key("path"));
    assert_eq!(
        loaded.get("attachments"),
        Some(&json!([{
            "id": "attachment-1",
            "name": "note.txt",
            "mimeType": "text/plain",
            "kind": "text",
            "size": 4,
            "text": "note",
        }]))
    );
}

/// ts: a slow write to one chat does not block writes to another chat
#[test]
fn a_slow_write_to_one_chat_does_not_block_writes_to_another_chat() {
    let dir = Scratch::new("aiden-chat-per-chat-queue-");
    let blocked_id: Arc<Mutex<Option<String>>> = Arc::default();
    let (entered, entered_rx) = mpsc::channel::<()>();
    let (release, released) = mpsc::channel::<()>();
    let released = Mutex::new(released);
    let blocked = blocked_id.clone();
    let store = store_with(
        dir.path(),
        Hooks {
            sync_file: Some(Box::new(move |target| {
                let name = target.file_name().unwrap().to_string_lossy().into_owned();
                let hold = blocked.lock().unwrap().as_ref().is_some_and(|id| name.starts_with(&format!(".{id}.json.")));
                if hold {
                    entered.send(()).unwrap();
                    released.lock().unwrap().recv().unwrap();
                }
                Ok(())
            })),
            sync_directory: Some(Box::new(|_| Ok(()))),
            on_read: None,
        },
    );
    let slow = id(&store.create(NewChat { title: Some("Slow".into()), ..Default::default() }).unwrap());
    let fast = id(&store.create(NewChat { title: Some("Fast".into()), ..Default::default() }).unwrap());
    *blocked_id.lock().unwrap() = Some(slow.clone());

    std::thread::scope(|s| {
        let slow_append = s.spawn(|| store.append_message(&slow, &user("large"), AppendMeta::default()));
        // The slow append is now inside its staged payload's sync.
        entered_rx.recv().unwrap();
        let same_chat_follow_up = s.spawn(|| store.rename(&slow, "Renamed after append", None));
        let (done, fast_done) = mpsc::channel();
        let (writer, fast_id) = (&store, &fast);
        s.spawn(move || done.send(writer.append_message(fast_id, &user("quick"), AppendMeta::default())).unwrap());
        let fast_result = fast_done.recv_timeout(Duration::from_secs(20));
        if fast_result.is_err() {
            // Unblock the slow write so the scope can end, then fail.
            *blocked_id.lock().unwrap() = None;
            release.send(()).unwrap();
        }
        fast_result.expect("a write to another chat waited for the slow write").unwrap();

        assert_eq!(contents(&store.get(&fast).unwrap().unwrap()), ["quick"]);
        // The slow append has not committed yet; its payload is still the old one.
        let pending = parse_file(&dir.join(&format!("{slow}.json")));
        assert_eq!(pending.get("messages").and_then(Value::as_array).map(Vec::len), Some(0));

        *blocked_id.lock().unwrap() = None;
        release.send(()).unwrap();
        slow_append.join().unwrap().unwrap();
        let renamed = same_chat_follow_up.join().unwrap().unwrap();
        // Same-chat operations stay ordered: the rename saw the appended message.
        assert_eq!(contents(&renamed), ["large"]);
    });
    let listed = store.list(None).unwrap();
    let mut rows: Vec<(String, String)> = listed
        .iter()
        .map(|chat| (str_of(chat, "title").unwrap().to_owned(), str_of(chat, "preview").unwrap().to_owned()))
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        [("Fast".to_owned(), "quick".to_owned()), ("Renamed after append".to_owned(), "large".to_owned())]
    );
}

/// ts: same-chat calls commit in call order even when index checks finish out of order
#[test]
fn same_chat_calls_commit_in_call_order_even_when_index_checks_finish_out_of_order() {
    let dir = Scratch::new("aiden-chat-admission-order-");
    // Hold the first call inside its check of the chat so a later call on the same chat is made
    // while it is still in flight (TS delays the first call's index check instead).
    let delay_next_lookup = Arc::new(AtomicBool::new(false));
    let (entered, entered_rx) = mpsc::channel::<()>();
    let (release, released) = mpsc::channel::<()>();
    let released = Mutex::new(released);
    let delay = delay_next_lookup.clone();
    let store = store_with(
        dir.path(),
        Hooks {
            on_read: Some(Box::new(move |target| {
                let chat_payload = target.file_name().is_some_and(|n| n != "index.json");
                if chat_payload && delay.swap(false, Ordering::SeqCst) {
                    entered.send(()).unwrap();
                    released.lock().unwrap().recv().unwrap();
                }
            })),
            ..Default::default()
        },
    );
    let chat = id(&store.create(NewChat { title: Some("Ordered".into()), ..Default::default() }).unwrap());
    store.list(None).unwrap();

    delay_next_lookup.store(true, Ordering::SeqCst);
    std::thread::scope(|s| {
        let appended = s.spawn(|| store.append_message(&chat, &user("first"), AppendMeta::default()));
        entered_rx.recv().unwrap();
        let (done, renamed) = mpsc::channel();
        let (writer, chat_id) = (&store, &chat);
        s.spawn(move || done.send(writer.rename(chat_id, "Renamed second", None)).unwrap());
        // The later call waits for the earlier one on the same chat.
        assert!(renamed.recv_timeout(Duration::from_millis(300)).is_err());
        release.send(()).unwrap();

        appended.join().unwrap().unwrap();
        let renamed = renamed.recv().unwrap().unwrap();
        assert_eq!(contents(&renamed), ["first"]);
    });
}

/// ts: removes an indexed chat even when its payload is corrupt
#[test]
fn removes_an_indexed_chat_even_when_its_payload_is_corrupt() {
    let dir = Scratch::new("aiden-chat-corrupt-remove-");
    let store = store(dir.path());
    let chat_id = id(&store.create(NewChat { title: Some("Corrupt payload".into()), ..Default::default() }).unwrap());
    let payload = dir.join(&format!("{chat_id}.json"));
    fs::write(&payload, "{not-json").unwrap();

    assert_eq!(store.get(&chat_id).unwrap(), None);
    store.remove(&chat_id).unwrap();

    assert!(!payload.exists());
    assert!(!store.list(None).unwrap().iter().any(|entry| str_of(entry, "id") == Some(chat_id.as_str())));
}

/// ts: transaction intent preserves assistant subagent references and index time
#[test]
fn transaction_intent_preserves_assistant_subagent_references_and_index_time() {
    let dir = Scratch::new("aiden-chat-reference-recovery-");
    let fail = Arc::new(AtomicBool::new(false));
    let flag = fail.clone();
    let interrupted = store_with(
        dir.path(),
        Hooks {
            sync_directory: Some(Box::new(|_| Ok(()))),
            sync_file: Some(Box::new(move |target| {
                if flag.load(Ordering::SeqCst) && target.to_string_lossy().ends_with(".index-write.tmp") {
                    return Err(io::Error::other("injected reference index failure"));
                }
                Ok(())
            })),
            on_read: None,
        },
    );
    let chat_id =
        id(&interrupted.create(NewChat { title: Some("Reference recovery".into()), ..Default::default() }).unwrap());
    let subagents = json!({ "version": 1, "generationId": "generation-recovery", "runIds": ["run-recovery"],
                            "total": 1, "completed": 1, "failed": 0, "timedOut": 0, "interrupted": 0 });
    fail.store(true, Ordering::SeqCst);
    let error = interrupted
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "Recovered assistant", "subagents": subagents.clone() }),
            AppendMeta::default(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("injected reference index failure"), "{error}");

    let restarted = crate::support::store(dir.path());
    let persisted = restarted.get(&chat_id).unwrap().unwrap();
    let listed = restarted.list(None).unwrap();
    assert_eq!(messages(&persisted)[0].get("subagents"), Some(&subagents));
    assert_eq!(
        listed.iter().find(|entry| str_of(entry, "id") == Some(chat_id.as_str())).unwrap().get("updatedAt"),
        persisted.get("updatedAt")
    );
    assert!(!dir.names().iter().any(|name| name.ends_with(".pending")));
}

/// ts: transaction intent removes same-id metadata for a mismatched payload before clearing
#[test]
fn transaction_intent_removes_same_id_metadata_for_a_mismatched_payload_before_clearing() {
    let dir = Scratch::new("aiden-chat-transaction-mismatch-");
    let store = store(dir.path());
    let chat =
        store.create(NewChat { title: Some("Mismatched pending payload".into()), ..Default::default() }).unwrap();
    let chat_id = id(&chat);
    let transaction = dir.join(&format!(".chat-transaction.{chat_id}.pending"));
    let mut mismatched = chat.clone();
    mismatched.insert("id", "different-chat-id".into());
    dir.write(&format!("{chat_id}.json"), &aiden_json::to_string(&Value::Object(mismatched)));
    fs::write(&transaction, "1\n").unwrap();

    let restarted = crate::support::store(dir.path());
    assert!(restarted.list(None).unwrap().is_empty());
    assert_eq!(parse_file(&dir.join("index.json")), json!([]));
    assert!(!transaction.exists());
}

/// ts: transaction reconciliation preserves its marker and index on operational payload reads
#[test]
fn transaction_reconciliation_preserves_its_marker_and_index_on_operational_payload_reads() {
    struct FailingRead {
        watched: std::path::PathBuf,
        fail: AtomicBool,
    }
    impl aiden_chats::ChatStoreIo for FailingRead {
        fn read_file(&self, target: &std::path::Path) -> io::Result<String> {
            if self.fail.load(Ordering::SeqCst) && target == self.watched {
                return Err(io::Error::other("injected transaction payload read failure"));
            }
            fs::read(target).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        }
    }
    let dir = Scratch::new("aiden-chat-transaction-io-");
    let initial = store(dir.path());
    let chat_id = id(&initial
        .create(NewChat { title: Some("Retry pending payload read".into()), ..Default::default() })
        .unwrap());
    let payload = dir.join(&format!("{chat_id}.json"));
    let transaction = dir.join(&format!(".chat-transaction.{chat_id}.pending"));
    fs::write(&transaction, "1\n").unwrap();
    let index_before = dir.read("index.json");
    let io = Arc::new(FailingRead { watched: payload, fail: AtomicBool::new(true) });
    let restarted =
        Arc::new(ChatStore::new(dir.path(), ChatStoreOptions { io: Some(io.clone()), ..Default::default() }));

    let error = restarted.list(None).unwrap_err();
    assert!(error.to_string().contains("injected transaction payload read failure"), "{error}");
    assert_eq!(dir.read("index.json"), index_before);
    assert!(transaction.exists());

    io.fail.store(false, Ordering::SeqCst);
    assert_eq!(restarted.list(None).unwrap().iter().map(id).collect::<Vec<_>>(), [chat_id]);
    assert!(!transaction.exists());
}

/// An I/O seam whose payload reads can be rejected (`readFile` throwing).
struct RejectRead {
    watched: std::path::PathBuf,
    fail: AtomicBool,
}

impl aiden_chats::ChatStoreIo for RejectRead {
    fn read_file(&self, target: &std::path::Path) -> io::Result<String> {
        if self.fail.load(Ordering::SeqCst) && target == self.watched {
            return Err(io::Error::other("injected payload I/O failure"));
        }
        fs::read(target).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn corrupt_index_names(dir: &Scratch) -> bool {
    dir.names().iter().any(|name| name.starts_with(".index.json.") && name.ends_with(".corrupt"))
}

/// ts: corrupt-index recovery aborts on operational payload reads without publishing an empty index
#[test]
fn corrupt_index_recovery_aborts_on_operational_payload_reads_without_publishing_an_empty_index() {
    let dir = Scratch::new("aiden-chat-recovery-io-");
    let chat_id = {
        let store = store(dir.path());
        id(&store.create(NewChat { title: Some("Survives transient I/O".into()), ..Default::default() }).unwrap())
    };
    let payload = dir.join(&format!("{chat_id}.json"));
    dir.write("index.json", "[{\"id\":\"truncated\"");
    let io = Arc::new(RejectRead { watched: payload, fail: AtomicBool::new(true) });
    let store = Arc::new(ChatStore::new(dir.path(), ChatStoreOptions { io: Some(io.clone()), ..Default::default() }));

    assert!(store.list(None).is_err());
    assert_eq!(dir.read("index.json"), "[{\"id\":\"truncated\"");
    assert!(!corrupt_index_names(&dir));

    io.fail.store(false, Ordering::SeqCst);
    assert_eq!(store.list(None).unwrap().iter().map(id).collect::<Vec<_>>(), [chat_id]);
}

/// ts: a valid index remains intact when canonical payload validation hits transient I/O
#[test]
fn a_valid_index_remains_intact_when_canonical_payload_validation_hits_transient_io() {
    let dir = Scratch::new("aiden-chat-valid-index-io-");
    let (chat_id, index_before) = {
        let initial = store(dir.path());
        let chat =
            initial.create(NewChat { title: Some("Retry valid index payload".into()), ..Default::default() }).unwrap();
        (id(&chat), dir.read("index.json"))
    };
    let payload = dir.join(&format!("{chat_id}.json"));
    let io = Arc::new(RejectRead { watched: payload, fail: AtomicBool::new(true) });
    let restarted =
        Arc::new(ChatStore::new(dir.path(), ChatStoreOptions { io: Some(io.clone()), ..Default::default() }));

    assert!(restarted.list(None).is_err());
    assert_eq!(dir.read("index.json"), index_before);
    assert!(!corrupt_index_names(&dir));

    io.fail.store(false, Ordering::SeqCst);
    let listed = restarted.list(None).unwrap();
    assert_eq!(listed.iter().map(id).collect::<Vec<_>>(), [chat_id.as_str()]);
    let chat = restarted.get(&chat_id).unwrap().unwrap();
    assert_eq!(str_of(&listed[0], "title"), str_of(&chat, "title"));
    assert_eq!(str_of(&listed[0], "workspaceId"), str_of(&chat, "workspaceId"));
    assert_eq!(listed[0].get("providerId"), chat.get("providerId"));
    assert_eq!(listed[0].get("model"), chat.get("model"));
}

/// ts: mixed-index recovery reconstructs only successfully validated same-id payloads
#[test]
fn mixed_index_recovery_reconstructs_only_successfully_validated_same_id_payloads() {
    let dir = Scratch::new("aiden-chat-mixed-index-");
    let store = store(dir.path());
    let missing = store.create(NewChat { title: Some("Missing payload ghost".into()), ..Default::default() }).unwrap();
    let mismatched =
        store.create(NewChat { title: Some("Mismatched payload ghost".into()), ..Default::default() }).unwrap();
    let survivor = store.create(NewChat { title: Some("Validated survivor".into()), ..Default::default() }).unwrap();
    let (missing_id, mismatched_id, survivor_id) = (id(&missing), id(&mismatched), id(&survivor));
    fs::remove_file(dir.join(&format!("{missing_id}.json"))).unwrap();
    let mut foreign = mismatched.clone();
    foreign.insert("id", "different-chat-id".into());
    dir.write(&format!("{mismatched_id}.json"), &aiden_json::to_string(&Value::Object(foreign)));
    let mut invalid = Object::new();
    invalid.insert("id", Value::Bool(false));
    invalid.insert("title", "invalid entry".into());
    dir.write(
        "index.json",
        &aiden_json::to_string(&json!([
            without_messages(&missing),
            without_messages(&mismatched),
            without_messages(&survivor),
            Value::Object(invalid)
        ])),
    );

    assert_eq!(store.list(None).unwrap().iter().map(id).collect::<Vec<_>>(), [survivor_id.as_str()]);
    let index = parse_file(&dir.join("index.json"));
    assert_eq!(
        index.as_array().unwrap().iter().map(|entry| entry.get("id").and_then(Value::as_str)).collect::<Vec<_>>(),
        [Some(survivor_id.as_str())]
    );
}

/// ts: create reconciles a newly installed payload after a transient index installation failure
#[test]
fn create_reconciles_a_newly_installed_payload_after_a_transient_index_installation_failure() {
    let dir = Scratch::new("aiden-chat-create-recovery-");
    let failures = Arc::new(AtomicUsize::new(1));
    let remaining = failures.clone();
    let interrupted = store_with(
        dir.path(),
        Hooks {
            sync_directory: Some(Box::new(|_| Ok(()))),
            sync_file: Some(Box::new(move |target| {
                if remaining.load(Ordering::SeqCst) > 0 && target.to_string_lossy().ends_with(".index-write.tmp") {
                    remaining.fetch_sub(1, Ordering::SeqCst);
                    return Err(io::Error::other("injected index installation failure"));
                }
                Ok(())
            })),
            on_read: None,
        },
    );
    let created = interrupted.create(NewChat { title: Some("Recovered create".into()), ..Default::default() }).unwrap();
    let listed = interrupted.list(None).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(str_of(&listed[0], "id"), Some(id(&created).as_str()));
    assert_eq!(str_of(&listed[0], "title"), Some("Recovered create"));
    assert!(!dir.names().iter().any(|name| name.ends_with(".pending")));
}

/// ts: create reconciles a payload installed before a transient directory-sync failure
#[test]
fn create_reconciles_a_payload_installed_before_a_transient_directory_sync_failure() {
    let dir = Scratch::new("aiden-chat-create-payload-recovery-");
    let syncs = Arc::new(AtomicUsize::new(0));
    let reject_at = Arc::new(AtomicUsize::new(2));
    let (count, at) = (syncs.clone(), reject_at.clone());
    let store = store_with(
        dir.path(),
        Hooks {
            sync_file: Some(Box::new(|_| Ok(()))),
            sync_directory: Some(Box::new(move |_| {
                let n = count.fetch_add(1, Ordering::SeqCst) + 1;
                if n == at.load(Ordering::SeqCst) {
                    at.store(usize::MAX, Ordering::SeqCst);
                    return Err(io::Error::other("injected payload directory sync failure"));
                }
                Ok(())
            })),
            on_read: None,
        },
    );
    let created =
        store.create(NewChat { title: Some("Recovered payload create".into()), ..Default::default() }).unwrap();
    assert_eq!(str_of(&store.get(&id(&created)).unwrap().unwrap(), "id"), Some(id(&created).as_str()));
    assert_eq!(store.list(None).unwrap()[0].get("id").and_then(Value::as_str), Some(id(&created).as_str()));
    assert!(!dir.names().iter().any(|name| name.ends_with(".pending")));
}

/// ts: create reports a private reconciliation error when installed metadata cannot be repaired
#[test]
fn create_reports_a_private_reconciliation_error_when_installed_metadata_cannot_be_repaired() {
    let dir = Scratch::new("aiden-chat-create-indeterminate-");
    let store = store_with(
        dir.path(),
        Hooks {
            sync_directory: Some(Box::new(|_| Ok(()))),
            sync_file: Some(Box::new(|target| {
                if target.to_string_lossy().ends_with(".index-write.tmp") {
                    return Err(io::Error::other("persistent index installation failure"));
                }
                Ok(())
            })),
            on_read: None,
        },
    );
    let error = store.create(NewChat { title: Some("Indeterminate create".into()), ..Default::default() }).unwrap_err();
    assert!(matches!(error, ChatStoreError::ReconciliationRequired { .. }), "{error}");
    assert!(dir.names().iter().any(|name| name.ends_with(".pending")));
}

const GRAB_TINY_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const GRAB_TINY_PNG_BYTES: f64 = 70.0;

fn sample_grabbed_element_json(id: &str, label: &str, with_thumb: bool) -> Value {
    use aiden_shared::browser_element_grab::{
        GRABBED_ELEMENT_SCHEMA_VERSION, GrabbedElementBoundingBox, GrabbedElementContextV1, GrabbedElementFramework,
        grabbed_element_thumbnail_id,
    };
    GrabbedElementContextV1 {
        version: GRABBED_ELEMENT_SCHEMA_VERSION,
        id: id.to_owned(),
        label: label.to_owned(),
        framework: GrabbedElementFramework::React,
        component_name: Some("PricingCard".to_owned()),
        component_stack: None,
        source: None,
        props: None,
        tag_name: "section".to_owned(),
        selector: "main > section.pricing".to_owned(),
        role: None,
        accessible_name: None,
        html_snippet: r#"<section class="pricing"></section>"#.to_owned(),
        text_preview: None,
        attributes: None,
        computed_styles: None,
        bounding_box: GrabbedElementBoundingBox { x: 0.0, y: 0.0, width: 400.0, height: 220.0 },
        page_url: "http://localhost:3000/pricing".to_owned(),
        page_title: None,
        viewport: None,
        in_iframe: None,
        thumbnail_attachment_id: with_thumb.then(|| grabbed_element_thumbnail_id(id).unwrap()),
        captured_at: 1_700_000_000_000.0,
    }
    .to_aiden_value()
}

/// ts: grabbedElements round-trip across createWithFirstMessage, append, restart, fork, export, title policy, and renderer projection
#[test]
fn grabbed_elements_round_trip_across_create_with_first_message_append_restart_fork_export_title_policy_and_renderer_projection()
 {
    use aiden_chats::contracts::derive_chat_title_seed;
    use aiden_chats::title::{TitlePromptInput, build_chat_rename_prompt, build_chat_title_prompt};
    use aiden_chats::{CopyVisibleHistory, FirstMessageChat, project_aiden_chat_export, project_visible_chat_message};
    use aiden_shared::browser_element_grab::grabbed_element_thumbnail_id;

    let dir = Scratch::new("aiden-chat-grab-");
    let store = store(dir.path());

    let first_element = sample_grabbed_element_json("el_first", "<PricingCard />", false);
    let created = store
        .create_with_first_message(FirstMessageChat {
            id: "22222222-2222-4222-8222-222222222222".to_owned(),
            title: None,
            workspace_id: "workspace-1".to_owned(),
            ephemeral: false,
            provider_id: None,
            model: None,
            thinking_level: None,
            turn_id: "turn-1".to_owned(),
            fingerprint: "fp-1".to_owned(),
            message: json!({
                "id": "msg-1",
                "content": "",
                "grabbedElements": [first_element.clone()],
            }),
            assert_current: &|| Ok(()),
        })
        .unwrap();
    assert_eq!(str_of(&created, "title"), Some("Element: <PricingCard />"));
    assert_eq!(messages(&created)[0].get("grabbedElements"), Some(&json!([first_element.clone()])));

    let second_element = sample_grabbed_element_json("el_second", "<HeroCta />", true);
    let thumb_attachment = json!({
        "id": grabbed_element_thumbnail_id("el_second").unwrap(),
        "name": "HeroCta.png",
        "mimeType": "image/png",
        "kind": "image",
        "size": GRAB_TINY_PNG_BYTES,
        "data": GRAB_TINY_PNG,
    });
    let created_id = id(&created);
    store
        .append_message(
            &created_id,
            &json!({ "role": "assistant", "content": "Looks good.", "grabbedElements": [second_element.clone()] }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(
            &created_id,
            &json!({
                "role": "user",
                "content": "Adjust padding",
                "attachments": [thumb_attachment.clone()],
                "grabbedElements": [second_element.clone()],
            }),
            AppendMeta::default(),
        )
        .unwrap();

    // Cold restart preserves user grabbedElements, strips assistant grabbedElements, and keeps thumbnail hashes.
    let reopened = crate::support::store(dir.path());
    let loaded = reopened.get(&created_id).unwrap().unwrap();
    let loaded_msgs = messages(&loaded);
    assert_eq!(loaded_msgs[0].get("grabbedElements"), Some(&json!([first_element.clone()])));
    assert_eq!(loaded_msgs[1].get("grabbedElements"), None);
    assert_eq!(loaded_msgs[2].get("grabbedElements"), Some(&json!([second_element.clone()])));

    // Renderer projection preserves grabbedElements and turns stored thumbnail into aiden-attachment:// URL.
    let with_refs = reopened.get_with_image_references(&created_id).unwrap().unwrap();
    let for_renderer = aiden_chats::chat_for_renderer(&with_refs);
    let renderer_msgs = messages(&for_renderer);
    assert_eq!(renderer_msgs[2].get("grabbedElements"), Some(&json!([second_element.clone()])));
    let thumb_url = renderer_msgs[2]
        .get("attachments")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|a| a.get("url"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(thumb_url.starts_with("aiden-attachment://image/"), "got {thumb_url}");

    // Copy/fork preserves grabbedElements on user messages.
    let copied = reopened
        .copy_visible_history_with(CopyVisibleHistory { source_chat_id: &created_id, ..Default::default() })
        .unwrap();
    let copied_msgs = messages(&copied);
    assert_eq!(copied_msgs[0].get("grabbedElements"), Some(&json!([first_element.clone()])));
    assert_eq!(copied_msgs[1].get("grabbedElements"), None);
    assert_eq!(copied_msgs[2].get("grabbedElements"), Some(&json!([second_element.clone()])));

    // Export preserves grabbedElements and strips thumbnailAttachmentId when image bytes are unavailable.
    let exported = project_aiden_chat_export(&loaded).unwrap();
    let exported_msgs = exported.get("chat").and_then(|c| c.get("messages")).and_then(Value::as_array).unwrap();
    assert_eq!(exported_msgs[0].get("grabbedElements"), Some(&json!([first_element.clone()])));
    assert_eq!(exported_msgs[2].get("grabbedElements"), Some(&json!([second_element.clone()])));

    let mut missing_thumb_chat = loaded.clone();
    let mut msg_no_bytes = loaded_msgs[2].clone();
    let mut stripped_thumb = thumb_attachment.clone();
    stripped_thumb.as_object_mut().unwrap().remove("data");
    stripped_thumb.as_object_mut().unwrap().insert("sha256", "b".repeat(64).into());
    msg_no_bytes.as_object_mut().unwrap().insert("attachments", json!([stripped_thumb]));
    missing_thumb_chat.insert("messages", json!([msg_no_bytes]));
    let exported_missing = project_aiden_chat_export(&missing_thumb_chat).unwrap();
    let missing_el = exported_missing.get("chat").and_then(|c| c.get("messages")).and_then(Value::as_array).unwrap()[0]
        .get("grabbedElements")
        .and_then(Value::as_array)
        .unwrap()[0]
        .clone();
    assert_eq!(missing_el.get("thumbnailAttachmentId"), None);

    // Title policy seeds from grabbed element and avoids grab-thumb_* filename noise.
    assert_eq!(
        derive_chat_title_seed(&json!({
            "content": "",
            "attachments": [thumb_attachment.clone()],
            "grabbedElements": [second_element.clone()],
        })),
        "Element: <HeroCta />"
    );
    let thumbs = vec![thumb_attachment.clone()];
    let grabs = vec![second_element.clone()];
    let title_prompt = build_chat_title_prompt(TitlePromptInput {
        content: "Tighten spacing",
        attachments: Some(&thumbs),
        grabbed_elements: Some(&grabs),
    });
    assert!(title_prompt.contains("- Element: <HeroCta />"), "{title_prompt}");
    assert!(!title_prompt.contains("HeroCta.png"), "{title_prompt}");
    let rename_prompt = build_chat_rename_prompt(&loaded_msgs);
    assert!(rename_prompt.contains("Element: <PricingCard />"), "{rename_prompt}");
    assert!(rename_prompt.contains("Element: <HeroCta />"), "{rename_prompt}");
    assert!(!rename_prompt.contains("Image: HeroCta.png"), "{rename_prompt}");

    // Corrupt entry on disk is dropped leniently on readChat without losing valid siblings.
    let file = dir.path().join(format!("{created_id}.json"));
    let mut raw: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    raw.as_object_mut().unwrap().get_mut("messages").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("grabbedElements", json!([{ "broken": true }, first_element.clone()]));
    fs::write(&file, aiden_json::to_string(&raw)).unwrap();
    let recovered = crate::support::store(dir.path()).get(&created_id).unwrap().unwrap();
    assert_eq!(messages(&recovered)[0].get("grabbedElements"), Some(&json!([first_element.clone()])));
    let projected = project_visible_chat_message(&raw.get("messages").and_then(Value::as_array).unwrap()[0]).unwrap();
    assert_eq!(projected.get("grabbedElements"), Some(&json!([first_element])));
}

/// `newChatUuid` in `create` and `copyVisibleHistory` (chat-store-core.ts:2390): an id that a chat's
/// helpers would be refused under is not given to a new chat or to a copy.
#[test]
fn a_new_chat_and_a_copy_get_an_id_their_helpers_may_use() {
    #[derive(Default)]
    struct Counting(std::sync::atomic::AtomicU64);
    impl aiden_core::IdSource for Counting {
        fn uuid(&self) -> String {
            format!("id-{}", self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
        }
    }
    let scratch = Scratch::new("aiden-chat-safe-ids-");
    let store = ChatStore::new(
        scratch.path(),
        ChatStoreOptions {
            ids: Some(Arc::new(Counting::default())),
            is_safe_chat_id: Some(|id| id.ends_with('7')),
            ..ChatStoreOptions::default()
        },
    );
    let chat = store.create(NewChat { workspace_id: Some("workspace-1".into()), ..NewChat::default() }).unwrap();
    assert!(id(&chat).ends_with('7'), "{}", id(&chat));
    let copy = store.copy_visible_history(&id(&chat), "workspace-1", None).unwrap();
    assert!(id(&copy).ends_with('7') && id(&copy) != id(&chat), "{}", id(&copy));
}
