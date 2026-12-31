//! port-of: main/services/data-store.test.ts

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use aiden_fs::{DataStore, DataStoreOptions, PublicationReceipt, PublicationState, StoreError, harden_private_file};
use aiden_json::{Value, json};

use crate::support::{Gate, Scratch};

fn parse_file(path: &std::path::Path) -> Value {
    aiden_json::parse(&fs::read_to_string(path).unwrap()).unwrap()
}

/// ts: serializes full config mutations so a delayed write cannot resurrect stale settings
#[test]
fn serializes_full_config_mutations_so_a_delayed_write_cannot_resurrect_stale_settings() {
    let dir = Scratch::new("aiden-data-store-");
    let store = Arc::new(DataStore::at(
        "config.json",
        json!({ "settings": { "computerUseEnabled": true, "appearance": "system" }, "providers": ["first"] }),
        dir.path(),
        DataStoreOptions::default(),
    ));
    store.save(store.load().unwrap(), &|| true).unwrap();

    let first_started = Gate::new();
    let release_first = Gate::new();
    let disable = {
        let (store, first_started, release_first) = (store.clone(), first_started.clone(), release_first.clone());
        std::thread::spawn(move || {
            store.mutate(|draft| {
                draft
                    .as_object_mut()
                    .unwrap()
                    .get_mut("settings")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("computerUseEnabled", false.into());
                first_started.open();
                release_first.wait();
                Ok(())
            })
        })
    };
    first_started.wait();
    let unrelated = {
        let store = store.clone();
        std::thread::spawn(move || {
            store.mutate(|draft| {
                let doc = draft.as_object_mut().unwrap();
                doc.get_mut("settings").unwrap().as_object_mut().unwrap().insert("appearance", "dark".into());
                doc.get_mut("providers").unwrap().as_array_mut().unwrap().push("second".into());
                Ok(())
            })
        })
    };
    while store.queued_writers() < 1 {
        std::thread::yield_now();
    }
    release_first.open();
    disable.join().unwrap().unwrap();
    unrelated.join().unwrap().unwrap();

    assert_eq!(
        store.load().unwrap(),
        json!({ "settings": { "computerUseEnabled": false, "appearance": "dark" }, "providers": ["first", "second"] })
    );
    assert_eq!(parse_file(&dir.join("config.json")), store.load().unwrap());
}

/// ts: DataStore receipt identifies ${stage} publication for ${protectedPublication ? "protected" : "ordinary"} updates
#[test]
fn data_store_receipt_identifies_stage_publication_for_protected_or_ordinary_updates() {
    for protected_publication in [false, true] {
        for stage in ["before", "after", "success"] {
            let dir = Scratch::new("aiden-data-store-receipt-");
            let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let error = format!("{stage} publication failure");
            let (fail_before, fail_after) = (fail.clone(), fail.clone());
            let (error_before, error_after) = (error.clone(), error.clone());
            let store = DataStore::at(
                "receipt.json",
                json!({ "value": "previous" }),
                dir.path(),
                DataStoreOptions {
                    reject_external_changes: protected_publication,
                    before_write_publish: Some(Arc::new(move |_, _| {
                        if fail_before.load(std::sync::atomic::Ordering::SeqCst) && stage == "before" {
                            return Err(StoreError::other(&error_before));
                        }
                        Ok(())
                    })),
                    after_write_publish: Some(Arc::new(move |_, _| {
                        if fail_after.load(std::sync::atomic::Ordering::SeqCst) && stage == "after" {
                            return Err(StoreError::other(&error_after));
                        }
                        Ok(())
                    })),
                    ..Default::default()
                },
            );
            store.mutate(|_| Ok(())).unwrap();
            let mut receipt = PublicationReceipt { state: PublicationState::Uncertain };
            fail.store(true, std::sync::atomic::Ordering::SeqCst);
            let update = store.update(
                |draft| {
                    draft.as_object_mut().unwrap().insert("value", "next".into());
                    Ok(())
                },
                &|| true,
                Some(&mut receipt),
            );
            if stage == "success" {
                update.unwrap();
            } else {
                assert_eq!(update.unwrap_err().to_string(), error);
            }
            assert_eq!(
                receipt.state,
                if stage == "before" { PublicationState::NotPublished } else { PublicationState::Published }
            );
            assert_eq!(
                parse_file(&dir.join("receipt.json")).get("value").unwrap().as_str().unwrap(),
                if stage == "before" { "previous" } else { "next" }
            );
        }
    }
}

/// ts: a compact store writes single-line JSON and still loads an indented file
#[test]
fn a_compact_store_writes_single_line_json_and_still_loads_an_indented_file() {
    let dir = Scratch::new("aiden-data-store-compact-");
    let file = dir.join("journal.json");
    let previous = json!({ "version": 1, "streams": [{ "id": "stream-1", "events": [1, 2, 3] }] });
    fs::write(&file, format!("{}\n", aiden_json::to_string_pretty(&previous))).unwrap();

    let compact = DataStore::at(
        "journal.json",
        json!({ "version": 1, "streams": [] }),
        dir.path(),
        DataStoreOptions { compact: true, ..Default::default() },
    );
    assert_eq!(compact.load().unwrap(), previous);
    assert!(!compact.loaded_from_corrupt_file().unwrap());

    let next = json!({ "version": 1, "streams": [{ "id": "stream-2", "events": [4] }] });
    compact.save(next.clone(), &|| true).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), format!("{}\n", aiden_json::to_string(&next)));
    let reopened =
        DataStore::at("journal.json", json!({ "version": 1, "streams": [] }), dir.path(), DataStoreOptions::default());
    assert_eq!(reopened.load().unwrap(), next);
}

/// ts: a storage preparation failure does not load defaults or publish over existing data
#[test]
fn a_storage_preparation_failure_does_not_load_defaults_or_publish_over_existing_data() {
    let dir = Scratch::new("aiden-storage-access-");
    let target = dir.join("config.json");
    fs::write(&target, r#"{"value":"preserve"}"#).unwrap();
    let store = DataStore::at(
        "config.json",
        json!({ "value": "default" }),
        dir.path(),
        DataStoreOptions {
            before_access: Some(Arc::new(|_| Err(StoreError::other("permission hardening failed")))),
            ..Default::default()
        },
    );
    assert!(store.load().unwrap_err().to_string().contains("permission hardening failed"));
    let error = store
        .mutate(|draft| {
            draft.as_object_mut().unwrap().insert("value", "lost".into());
            Ok(())
        })
        .unwrap_err();
    assert!(error.to_string().contains("permission hardening failed"));
    assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"value":"preserve"}"#);
}

/// ts: a concurrent private-store read accepts only its own active publication link
#[test]
fn a_concurrent_private_store_read_accepts_only_its_own_active_publication_link() {
    let dir = Scratch::new("aiden-private-publication-");
    let file = dir.join("config.json");
    let outside = dir.join("unapproved-link");
    fs::write(&file, r#"{"value":1}"#).unwrap();
    let me: Arc<OnceLock<Weak<DataStore<Value>>>> = Arc::new(OnceLock::new());
    let hook_me = me.clone();
    let (hook_file, hook_outside, access_file) = (file.clone(), outside.clone(), file.clone());
    let store = Arc::new(DataStore::at(
        "config.json",
        json!({ "value": 0 }),
        dir.path(),
        DataStoreOptions {
            file_mode: Some(0o600),
            reload_before_write: true,
            reject_external_changes: true,
            before_access: Some(Arc::new(move |owned| harden_private_file(&access_file, owned))),
            after_protected_publish: Some(Arc::new(move || {
                let store = hook_me.get().and_then(Weak::upgrade).unwrap();
                assert_eq!(
                    fs::metadata(&hook_file).unwrap().nlink(),
                    2,
                    "publication temporarily owns canonical and staging names"
                );
                assert_eq!(store.load().unwrap().get("value"), Some(&json!(2)));
                fs::hard_link(&hook_file, &hook_outside).unwrap();
                assert!(store.load().unwrap_err().to_string().contains("storage must be a private"));
                fs::remove_file(&hook_outside).unwrap();
                assert_eq!(store.load().unwrap().get("value"), Some(&json!(2)));
                Ok(())
            })),
            ..Default::default()
        },
    ));
    me.set(Arc::downgrade(&store)).unwrap();
    store
        .mutate(|draft| {
            draft.as_object_mut().unwrap().insert("value", 2.into());
            Ok(())
        })
        .unwrap();
    assert_eq!(fs::metadata(&file).unwrap().nlink(), 1);
    assert_eq!(store.load().unwrap().get("value"), Some(&json!(2)));
}

/// Rust-only: another thread may start to publish after a reader noted which links are the store's
/// own. That reader looks again; it must not take the new link for a foreign one and fail.
#[test]
fn a_read_that_a_publication_overtakes_still_answers() {
    let dir = Scratch::new("aiden-private-publication-overtakes-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"value":1}"#).unwrap();
    let (overtake, published, release) = (Gate::new(), Gate::new(), Gate::new());
    let armed = Arc::new(AtomicBool::new(false));
    let (hook_armed, hook_overtake, hook_published) = (armed.clone(), overtake.clone(), published.clone());
    let (link_file, link_published, link_release) = (file.clone(), published.clone(), release.clone());
    let access_file = file.clone();
    let store = Arc::new(DataStore::at(
        "config.json",
        json!({ "value": 0 }),
        dir.path(),
        DataStoreOptions {
            file_mode: Some(0o600),
            reload_before_write: true,
            reject_external_changes: true,
            before_access: Some(Arc::new(move |owned| {
                if hook_armed.swap(false, Ordering::SeqCst) {
                    assert!(owned.is_empty(), "nothing is published yet");
                    hook_overtake.open();
                    hook_published.wait();
                }
                harden_private_file(&access_file, owned)
            })),
            after_protected_publish: Some(Arc::new(move || {
                assert_eq!(fs::metadata(&link_file).unwrap().nlink(), 2);
                link_published.open();
                link_release.wait();
                Ok(())
            })),
            ..Default::default()
        },
    ));
    assert_eq!(store.load().unwrap().get("value"), Some(&json!(1)));

    let writer = std::thread::spawn({
        let (store, overtake) = (store.clone(), overtake.clone());
        move || {
            overtake.wait();
            store.mutate(|draft| {
                draft.as_object_mut().unwrap().insert("value", 2.into());
                Ok(())
            })
        }
    });
    armed.store(true, Ordering::SeqCst);
    let read = store.load();
    release.open();
    writer.join().unwrap().unwrap();
    assert_eq!(read.expect("the read looked again").get("value"), Some(&json!(2)));
}

/// Rust-only: `load_shared` answers what `load` does through every kind of change.
#[test]
fn a_shared_load_follows_saves_reloads_and_replaced_files_exactly_as_load_does() {
    let dir = Scratch::new("aiden-data-store-shared-");
    let store = DataStore::at("config.json", json!({ "n": 0 }), dir.path(), DataStoreOptions::default());
    let both = |n: i64| {
        let shared = store.load_shared().unwrap();
        assert_eq!(*shared, json!({ "n": n }));
        assert_eq!(*shared, store.load().unwrap());
        shared
    };

    let first = both(0);
    assert!(Arc::ptr_eq(&first, &both(0)), "an unchanged document is not copied");

    store.save(json!({ "n": 1 }), &|| true).unwrap();
    let saved = both(1);
    assert_eq!(*first, json!({ "n": 0 }), "a held document never changes under its reader");

    store
        .mutate(|draft| {
            draft.as_object_mut().unwrap().insert("n", 2.into());
            Ok(())
        })
        .unwrap();
    both(2);
    assert_eq!(*saved, json!({ "n": 1 }));
    assert!(store.mutate(|_| -> Result<(), _> { Err(StoreError::other("refused")) }).is_err());
    both(2);

    // An outside edit, in place and by rename: both reads keep the cache until a reload.
    fs::write(dir.join("config.json"), "{\"n\":3}").unwrap();
    both(2);
    assert!(store.reload().unwrap());
    both(3);
    fs::write(dir.join("next.json"), "{\"n\":4}").unwrap();
    fs::rename(dir.join("next.json"), dir.join("config.json")).unwrap();
    assert!(store.reload().unwrap());
    both(4);
    fs::remove_file(dir.join("config.json")).unwrap();
    assert!(store.reload().unwrap());
    both(0);
}

/// Rust-only: readers racing a writer see whole documents, in order.
#[test]
fn shared_loads_racing_a_writer_only_move_forward() {
    let dir = Scratch::new("aiden-data-store-shared-race-");
    let store = DataStore::at("config.json", json!({ "a": 0, "b": 0 }), dir.path(), DataStoreOptions::default());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let mut last = 0;
                while last < 20 {
                    let doc = store.load_shared().unwrap();
                    let read = |key| doc.get(key).and_then(Value::as_i64).unwrap();
                    assert_eq!(read("a"), read("b"));
                    assert!(read("a") >= last);
                    last = read("a");
                }
            });
        }
        for n in 1..=20 {
            store.save(json!({ "a": n, "b": n }), &|| true).unwrap();
        }
    });
}
