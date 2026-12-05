//! port-of: main/services/data-store.resilience.test.ts
//!
//! The `DataStore` cases. The seven `chat store:` cases live in
//! `rust/crates/aiden-chats/tests/parity/data_store_resilience.rs`.

use std::fs;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_fs::sha256::sha256_hex;
use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::{Value, json};

use crate::support::{Gate, Scratch, is_root, mkfifo};

fn store_at(dir: &Scratch, name: &str, default: Value, options: DataStoreOptions<Value>) -> DataStore<Value> {
    DataStore::at(name, default, dir.path(), options)
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn parse(path: &Path) -> Value {
    aiden_json::parse(&read(path)).unwrap()
}

/// Sets `key` on a draft document, as a mutation body (`draft.key = value`).
fn set(draft: &mut Value, key: &str, value: impl Into<Value>) -> Result<(), StoreError> {
    draft.as_object_mut().unwrap().insert(key, value.into());
    Ok(())
}

fn count_of(value: &Value) -> f64 {
    value.get("count").and_then(Value::as_f64).unwrap()
}

fn protected() -> DataStoreOptions<Value> {
    DataStoreOptions { reload_before_write: true, reject_external_changes: true, ..Default::default() }
}

fn rescued(dir: &Scratch) -> Vec<String> {
    dir.names().into_iter().filter(|n| n.contains(".invalid-")).collect()
}

fn conflicts(dir: &Scratch) -> Vec<String> {
    dir.names().into_iter().filter(|n| n.starts_with("config.json.conflict-")).collect()
}

/// ts: DataStore.load returns the default value when the file is missing
#[test]
fn data_store_load_returns_the_default_value_when_the_file_is_missing() {
    let dir = Scratch::new("aiden-ds-missing-");
    let store = store_at(&dir, "absent.json", json!({ "count": 0 }), DataStoreOptions::default());
    assert_eq!(store.load().unwrap(), json!({ "count": 0 }));
}

/// ts: DataStore.load returns the default value when the file is corrupt JSON
#[test]
fn data_store_load_returns_the_default_value_when_the_file_is_corrupt_json() {
    let dir = Scratch::new("aiden-ds-corrupt-");
    fs::write(dir.join("config.json"), "{not valid json").unwrap();
    let store = store_at(&dir, "config.json", json!({ "count": 99 }), DataStoreOptions::default());
    assert_eq!(store.load().unwrap(), json!({ "count": 99 }));
    assert!(store.loaded_from_corrupt_file().unwrap());
}

/// ts: DataStore rejects invalid UTF-8 without rewriting the original bytes
#[test]
fn data_store_rejects_invalid_utf_8_without_rewriting_the_original_bytes() {
    let dir = Scratch::new("aiden-ds-invalid-utf8-");
    let file = dir.join("config.json");
    let mut invalid = br#"{"value":""#.to_vec();
    invalid.push(0xff);
    invalid.extend_from_slice(br#""}"#);
    fs::write(&file, &invalid).unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "value": "default" }),
        DataStoreOptions {
            preserve_corrupt_file: true,
            reload_before_write: true,
            reject_corrupt_write: true,
            reject_external_changes: true,
            ..Default::default()
        },
    );

    assert_eq!(store.load().unwrap(), json!({ "value": "default" }));
    assert!(store.loaded_from_corrupt_file().unwrap());
    let error = store.mutate(|d| set(d, "value", "replacement")).unwrap_err();
    assert!(matches!(error, StoreError::CorruptWrite));
    assert_eq!(fs::read(&file).unwrap(), invalid);
}

/// ts: DataStore normalizes valid JSON with the wrong runtime shape
#[test]
fn data_store_normalizes_valid_json_with_the_wrong_runtime_shape() {
    let dir = Scratch::new("aiden-ds-normalize-");
    fs::write(dir.join("config.json"), "null").unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            normalize: Some(Arc::new(|v: &Value| if v.is_object() { v.clone() } else { json!({ "count": 7 }) })),
            ..Default::default()
        },
    );
    assert_eq!(store.load().unwrap(), json!({ "count": 7 }));
    assert!(!store.loaded_from_corrupt_file().unwrap());
}

fn count_is_number(v: &Value) -> bool {
    v.get("count").and_then(Value::as_f64).is_some()
}

/// ts: DataStore exposes valid-but-unsafe normalization state until a safe save
#[test]
fn data_store_exposes_valid_but_unsafe_normalization_state_until_a_safe_save() {
    let dir = Scratch::new("aiden-ds-unsafe-");
    fs::write(dir.join("config.json"), r#"{"count":"bad"}"#).unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            normalize: Some(Arc::new(|v: &Value| if count_is_number(v) { v.clone() } else { json!({ "count": 7 }) })),
            is_safe: Some(Arc::new(count_is_number)),
            ..Default::default()
        },
    );
    assert_eq!(store.load().unwrap(), json!({ "count": 7 }));
    assert!(store.loaded_from_unsafe_file().unwrap());
    store.save(json!({ "count": 8 }), &|| true).unwrap();
    assert!(!store.loaded_from_unsafe_file().unwrap());
}

/// ts: DataStore can make valid-but-unsafe files permanently read-only
#[test]
fn data_store_can_make_valid_but_unsafe_files_permanently_read_only() {
    let dir = Scratch::new("aiden-ds-reject-unsafe-");
    let target = dir.join("config.json");
    let original = r#"{"count":"future-value"}"#;
    fs::write(&target, original).unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            normalize: Some(Arc::new(|_| json!({ "count": 7 }))),
            is_safe: Some(Arc::new(|_| false)),
            reload_before_write: true,
            reject_unsafe_write: true,
            ..Default::default()
        },
    );
    let error = store.mutate(|d| set(d, "count", 8)).unwrap_err();
    assert!(matches!(error, StoreError::UnsafeWrite));
    assert_eq!(read(&target), original);
}

/// ts: DataStore rejects a proposed write that violates its safety schema
#[test]
fn data_store_rejects_a_proposed_write_that_violates_its_safety_schema() {
    let dir = Scratch::new("aiden-ds-proposed-unsafe-");
    let target = dir.join("config.json");
    fs::write(&target, r#"{"count":1}"#).unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            is_safe: Some(Arc::new(|v: &Value| v.get("count").and_then(Value::as_f64).is_some_and(|n| n <= 10.0))),
            ..Default::default()
        },
    );
    assert!(matches!(store.save(json!({ "count": 11 }), &|| true).unwrap_err(), StoreError::UnsafeWrite));
    assert_eq!(parse(&target), json!({ "count": 1 }));
}

/// ts: DataStore refuses a regular file above its configured read ceiling
#[test]
fn data_store_refuses_a_regular_file_above_its_configured_read_ceiling() {
    let dir = Scratch::new("aiden-ds-oversized-");
    fs::write(dir.join("config.json"), aiden_json::to_string(&json!({ "value": "x".repeat(128) }))).unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "value": "default" }),
        DataStoreOptions { max_bytes: Some(64), ..Default::default() },
    );
    assert_eq!(store.load().unwrap(), json!({ "value": "default" }));
    assert!(store.loaded_from_corrupt_file().unwrap());
}

/// ts: DataStore rejects JSON escaping that expands a write above its byte ceiling
#[test]
fn data_store_rejects_json_escaping_that_expands_a_write_above_its_byte_ceiling() {
    let dir = Scratch::new("aiden-ds-expanded-write-");
    let target = dir.join("config.json");
    fs::write(&target, r#"{"value":"safe"}"#).unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "value": "default" }),
        DataStoreOptions { max_bytes: Some(64), ..Default::default() },
    );
    let error = store.save(json!({ "value": "\0".repeat(20) }), &|| true).unwrap_err();
    assert!(matches!(error, StoreError::UnsafeWrite));
    assert_eq!(parse(&target), json!({ "value": "safe" }));
}

/// ts: DataStore.load caches: a second load does not re-read disk
#[test]
fn data_store_load_caches_a_second_load_does_not_re_read_disk() {
    let dir = Scratch::new("aiden-ds-cache-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"count":7}"#).unwrap();
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default());
    assert_eq!(count_of(&store.load().unwrap()), 7.0);
    fs::write(&file, r#"{"count":999}"#).unwrap();
    assert_eq!(count_of(&store.load().unwrap()), 7.0);
}

/// ts: DataStore.reload re-reads disk and reports whether the contents changed
#[test]
fn data_store_reload_re_reads_disk_and_reports_whether_the_contents_changed() {
    let dir = Scratch::new("aiden-ds-reload-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"count":7}"#).unwrap();
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default());
    assert_eq!(count_of(&store.load().unwrap()), 7.0);
    fs::write(&file, r#"{"count":999}"#).unwrap();
    assert!(store.reload().unwrap());
    assert_eq!(count_of(&store.load().unwrap()), 999.0);
    assert!(!store.reload().unwrap(), "a second reload has nothing new to report");
}

/// ts: DataStore.reload sees an edit that shares the previous size and mtime
#[test]
fn data_store_reload_sees_an_edit_that_shares_the_previous_size_and_mtime() {
    let dir = Scratch::new("aiden-ds-same-size-");
    let file = dir.join("config.json");
    let store = store_at(&dir, "config.json", json!({ "id": "" }), DataStoreOptions::default());
    fs::write(&file, r#"{"id":"aaa"}"#).unwrap();
    assert_eq!(store.load().unwrap().get("id").unwrap().as_str(), Some("aaa"));
    let info = fs::metadata(&file).unwrap();
    let (modified, accessed, size) = (info.modified().unwrap(), info.accessed().unwrap(), info.len());

    fs::write(&file, r#"{"id":"bbb"}"#).unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified).set_accessed(accessed))
        .unwrap();
    assert_eq!(fs::metadata(&file).unwrap().len(), size, "the two edits really are the same size");

    assert!(store.reload().unwrap());
    assert_eq!(store.load().unwrap().get("id").unwrap().as_str(), Some("bbb"));
}

/// ts: DataStore preserves an unparseable file before overwriting it when asked
#[test]
fn data_store_preserves_an_unparseable_file_before_overwriting_it_when_asked() {
    let dir = Scratch::new("aiden-ds-corrupt-keep-");
    let file = dir.join("config.json");
    let broken = r#"{ "count": oops }"#;
    fs::write(&file, broken).unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions { preserve_corrupt_file: true, ..Default::default() },
    );
    assert_eq!(store.load().unwrap(), json!({ "count": 0 }), "still falls back to defaults");
    store.save(json!({ "count": 5 }), &|| true).unwrap();

    let rescued = rescued(&dir);
    assert_eq!(rescued.len(), 1);
    assert_eq!(read(&dir.join(&rescued[0])), broken);
    assert_eq!(parse(&file), json!({ "count": 5 }));
}

/// ts: DataStore leaves no rescue copy for a regenerable cache
#[test]
fn data_store_leaves_no_rescue_copy_for_a_regenerable_cache() {
    let dir = Scratch::new("aiden-ds-corrupt-drop-");
    fs::write(dir.join("config.json"), "{ nope").unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions { preserve_corrupt_file: false, ..Default::default() },
    );
    store.save(json!({ "count": 5 }), &|| true).unwrap();
    assert_eq!(dir.names(), ["config.json"], "an explicit cache opt-out leaves no litter");
}

/// ts: DataStore only rescues the corrupt file once, not on every later write
#[test]
fn data_store_only_rescues_the_corrupt_file_once_not_on_every_later_write() {
    let dir = Scratch::new("aiden-ds-corrupt-once-");
    fs::write(dir.join("config.json"), "{ nope").unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions { preserve_corrupt_file: true, ..Default::default() },
    );
    store.save(json!({ "count": 1 }), &|| true).unwrap();
    store.save(json!({ "count": 2 }), &|| true).unwrap();
    store.mutate(|d| set(d, "count", count_of(d) + 1.0)).unwrap();
    assert_eq!(rescued(&dir).len(), 1);
}

/// ts: DataStore keeps a torn (truncated) file by default before replacing it
#[test]
fn data_store_keeps_a_torn_truncated_file_by_default_before_replacing_it() {
    let dir = Scratch::new("aiden-ds-truncated-");
    let file = dir.join("state.json");
    let entries: Vec<Value> = (0..40).map(|index| json!({ "index": index })).collect();
    let whole = aiden_json::to_string(&json!({ "entries": entries }));
    let torn = &whole[..whole.len() / 2];
    fs::write(&file, torn).unwrap();
    let store = store_at(&dir, "state.json", json!({ "entries": [] }), DataStoreOptions::default());

    assert_eq!(store.load().unwrap(), json!({ "entries": [] }));
    store
        .mutate(|d| {
            d.as_object_mut().unwrap().get_mut("entries").unwrap().as_array_mut().unwrap().push(json!({ "index": -1 }));
            Ok(())
        })
        .unwrap();

    let rescued = rescued(&dir);
    assert_eq!(rescued.len(), 1);
    assert_eq!(read(&dir.join(&rescued[0])), torn);
    assert_eq!(parse(&file), json!({ "entries": [{ "index": -1 }] }));
}

/// ts: DataStore keeps the original bytes of a file it could not read (EACCES)
#[test]
fn data_store_keeps_the_original_bytes_of_a_file_it_could_not_read_eacces() {
    if is_root() {
        return; // root bypasses file permissions
    }
    let dir = Scratch::new("aiden-ds-eacces-");
    let file = dir.join("state.json");
    let original = r#"{"count":41,"note":"hand-maintained"}"#;
    fs::write(&file, original).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    let store = store_at(&dir, "state.json", json!({ "count": 0 }), DataStoreOptions::default());

    assert_eq!(store.load().unwrap(), json!({ "count": 0 }));
    assert!(store.loaded_from_corrupt_file().unwrap());
    store.save(json!({ "count": 1 }), &|| true).unwrap();

    let rescued = rescued(&dir);
    assert_eq!(rescued.len(), 1);
    fs::set_permissions(dir.join(&rescued[0]), fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(read(&dir.join(&rescued[0])), original);
    assert_eq!(parse(&file), json!({ "count": 1 }));
}

/// ts: DataStore refuses to replace an unreadable file it cannot set aside
#[test]
fn data_store_refuses_to_replace_an_unreadable_file_it_cannot_set_aside() {
    if is_root() {
        return; // root bypasses directory permissions
    }
    let dir = Scratch::new("aiden-ds-locked-dir-");
    let file = dir.join("state.json");
    fs::write(&file, "{ torn").unwrap();
    let store = store_at(&dir, "state.json", json!({ "count": 0 }), DataStoreOptions::default());
    store.load().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();

    assert!(store.save(json!({ "count": 1 }), &|| true).is_err());

    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(read(&file), "{ torn");
    assert_eq!(dir.names(), ["state.json"]);
}

/// ts: DataStore refreshes before a protected mutation and preserves a new JSON typo
#[test]
fn data_store_refreshes_before_a_protected_mutation_and_preserves_a_new_json_typo() {
    let dir = Scratch::new("aiden-ds-external-corrupt-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"count":1}"#).unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions { reload_before_write: true, reject_corrupt_write: true, ..Default::default() },
    );
    assert_eq!(store.load().unwrap(), json!({ "count": 1 }));
    let broken = r#"{ "count": broken after load }"#;
    fs::write(&file, broken).unwrap();

    let error = store.mutate(|d| set(d, "count", count_of(d) + 1.0)).unwrap_err();
    assert!(error.to_string().contains("does not parse"));
    assert_eq!(read(&file), broken);
}

/// ts: DataStore rejects a stale save after a valid external edit
#[test]
fn data_store_rejects_a_stale_save_after_a_valid_external_edit() {
    let dir = Scratch::new("aiden-ds-external-valid-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"count":1}"#).unwrap();
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), protected());
    assert_eq!(store.load().unwrap(), json!({ "count": 1 }));
    let edited = r#"{"count":2}"#;
    fs::write(&file, edited).unwrap();

    let error = store.save(json!({ "count": 3 }), &|| true).unwrap_err();
    assert!(error.to_string().contains("changed outside"));
    assert_eq!(read(&file), edited);
}

/// ts: DataStore rejects a first save when it discovers an existing file
#[test]
fn data_store_rejects_a_first_save_when_it_discovers_an_existing_file() {
    let dir = Scratch::new("aiden-ds-first-save-existing-");
    let file = dir.join("config.json");
    let existing = r#"{"count":4}"#;
    fs::write(&file, existing).unwrap();
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), protected());

    let error = store.save(json!({ "count": 5 }), &|| true).unwrap_err();
    assert!(error.to_string().contains("changed outside"));
    assert_eq!(read(&file), existing);
}

/// ts: DataStore rejects an external edit made during an async mutation
#[test]
fn data_store_rejects_an_external_edit_made_during_an_async_mutation() {
    let dir = Scratch::new("aiden-ds-mid-mutation-edit-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"count":1}"#).unwrap();
    let store = Arc::new(store_at(&dir, "config.json", json!({ "count": 0 }), protected()));
    let (started, release) = (Gate::new(), Gate::new());
    let update = {
        let (store, started, release) = (store.clone(), started.clone(), release.clone());
        std::thread::spawn(move || {
            store.mutate(|d| {
                started.open();
                release.wait();
                set(d, "count", 2)
            })
        })
    };
    started.wait();
    let edited = r#"{"count":99,"externallyAdded":true}"#;
    fs::write(&file, edited).unwrap();
    release.open();

    let error = update.join().unwrap().unwrap_err();
    assert!(error.to_string().contains("changed outside"));
    assert_eq!(read(&file), edited);
}

/// ts: DataStore protected publication never overwrites a file created after the hold
#[test]
fn data_store_protected_publication_never_overwrites_a_file_created_after_the_hold() {
    let dir = Scratch::new("aiden-ds-post-hold-edit-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"count":1}"#).unwrap();
    let edited = r#"{"count":99,"external":true}"#;
    let runs = Arc::new(AtomicUsize::new(0));
    let (hook_runs, hook_file) = (runs.clone(), file.clone());
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            before_protected_publish: Some(Arc::new(move || {
                hook_runs.fetch_add(1, Ordering::SeqCst);
                fs::write(&hook_file, edited).unwrap();
                Ok(())
            })),
            ..protected()
        },
    );

    let error = store.mutate(|d| set(d, "count", 2)).unwrap_err();
    assert!(error.to_string().contains("changed outside"));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(read(&file), edited);
    assert!(!dir.names().iter().any(|n| n.ends_with(".held")));
}

/// ts: DataStore restores a special file swapped into the canonical path before the hold
#[test]
fn data_store_restores_a_special_file_swapped_into_the_canonical_path_before_the_hold() {
    let dir = Scratch::new("aiden-ds-pre-hold-special-swap-");
    let file = dir.join("config.json");
    let original = r#"{"count":1}"#;
    fs::write(&file, original).unwrap();
    let displaced = dir.join("original.json");
    let symlink_target = dir.join("symlink-target.json");
    fs::write(&symlink_target, r#"{"count":9}"#).unwrap();
    let (hook_file, hook_displaced, hook_target) = (file.clone(), displaced.clone(), symlink_target.clone());
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            before_protected_hold: Some(Arc::new(move || {
                fs::rename(&hook_file, &hook_displaced).unwrap();
                std::os::unix::fs::symlink(&hook_target, &hook_file).unwrap();
                Ok(())
            })),
            ..protected()
        },
    );

    assert!(matches!(store.mutate(|d| set(d, "count", 2)).unwrap_err(), StoreError::ExternalChange));
    assert!(fs::symlink_metadata(&file).unwrap().file_type().is_symlink());
    assert_eq!(read(&displaced), original);
    assert!(!dir.names().iter().any(|n| n.ends_with(".held")));
}

/// ts: DataStore restores a directory swapped into the canonical path before the hold
#[test]
fn data_store_restores_a_directory_swapped_into_the_canonical_path_before_the_hold() {
    let dir = Scratch::new("aiden-ds-pre-hold-directory-swap-");
    let file = dir.join("config.json");
    let original = r#"{"count":1}"#;
    fs::write(&file, original).unwrap();
    let displaced = dir.join("original.json");
    let nested = file.join("nested");
    let (hook_file, hook_displaced, hook_nested) = (file.clone(), displaced.clone(), nested.clone());
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            before_protected_hold: Some(Arc::new(move || {
                fs::rename(&hook_file, &hook_displaced).unwrap();
                fs::create_dir(&hook_file).unwrap();
                fs::write(&hook_nested, "preserve directory contents").unwrap();
                Ok(())
            })),
            ..protected()
        },
    );

    assert!(matches!(store.mutate(|d| set(d, "count", 2)).unwrap_err(), StoreError::ExternalChange));
    assert!(fs::symlink_metadata(&file).unwrap().is_dir());
    assert_eq!(read(&nested), "preserve directory contents");
    assert_eq!(read(&displaced), original);
    assert!(!dir.names().iter().any(|n| n.ends_with(".held")));
}

fn rewrite_through(handle: &Mutex<fs::File>, text: &str) {
    use std::io::{Seek, SeekFrom, Write};
    let mut handle = handle.lock().unwrap();
    handle.set_len(0).unwrap();
    handle.seek(SeekFrom::Start(0)).unwrap();
    handle.write_all(text.as_bytes()).unwrap();
    handle.sync_all().unwrap();
}

/// ts: DataStore preserves an in-place edit made through the pre-rename file descriptor
#[test]
fn data_store_preserves_an_in_place_edit_made_through_the_pre_rename_file_descriptor() {
    let dir = Scratch::new("aiden-ds-held-inode-edit-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"count":1}"#).unwrap();
    let handle = Arc::new(Mutex::new(fs::File::options().read(true).write(true).open(&file).unwrap()));
    let edited = r#"{"count":99,"external":true}"#;
    let hook_handle = handle.clone();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            before_protected_publish: Some(Arc::new(move || {
                rewrite_through(&hook_handle, edited);
                Ok(())
            })),
            ..protected()
        },
    );

    let error = store.mutate(|d| set(d, "count", 2)).unwrap_err();
    assert!(error.to_string().contains("changed outside"));
    assert_eq!(read(&file), edited);
}

/// ts: DataStore keeps an old descriptor recoverable after the protected write returns
#[test]
fn data_store_keeps_an_old_descriptor_recoverable_after_the_protected_write_returns() {
    let dir = Scratch::new("aiden-ds-late-held-inode-edit-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"count":1}"#).unwrap();
    let handle = Mutex::new(fs::File::options().read(true).write(true).open(&file).unwrap());
    let edited = r#"{"count":99,"lateExternal":true}"#;
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), protected());

    store.mutate(|d| set(d, "count", 2)).unwrap();
    rewrite_through(&handle, edited);

    assert_eq!(parse(&file), json!({ "count": 2 }));
    assert_eq!(store.load().unwrap(), json!({ "count": 2 }), "a committed write must refresh its cache");
    store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default()).load().unwrap();
    let conflict = conflicts(&dir);
    assert_eq!(conflict.len(), 1);
    assert_eq!(read(&dir.join(&conflict[0])), edited);
}

/// ts: DataStore recovery preserves special held-file candidates as conflicts
#[test]
fn data_store_recovery_preserves_special_held_file_candidates_as_conflicts() {
    let dir = Scratch::new("aiden-ds-special-held-");
    let canonical = dir.join("config.json");
    fs::write(&canonical, r#"{"count":2}"#).unwrap();
    std::os::unix::fs::symlink(&canonical, dir.join(".config.json.absent.00000000-0000-4000-8000-000000000006.held"))
        .unwrap();
    mkfifo(&dir.join(".config.json.absent.00000000-0000-4000-8000-000000000007.held"));

    let store = store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default());
    assert_eq!(store.load().unwrap(), json!({ "count": 2 }));
    let conflicts = conflicts(&dir);
    assert_eq!(conflicts.len(), 2);
    let mut types: Vec<&str> = conflicts
        .iter()
        .map(|name| {
            let info = fs::symlink_metadata(dir.join(name)).unwrap();
            if info.file_type().is_symlink() {
                "symlink"
            } else if info.file_type().is_fifo() {
                "fifo"
            } else {
                "other"
            }
        })
        .collect();
    types.sort_unstable();
    assert_eq!(types, ["fifo", "symlink"]);
}

/// ts: DataStore refuses a canonical FIFO or symlink without blocking startup
#[test]
fn data_store_refuses_a_canonical_fifo_or_symlink_without_blocking_startup() {
    let dir = Scratch::new("aiden-ds-special-canonical-");
    let canonical = dir.join("config.json");
    mkfifo(&canonical);
    // The TS deadline race (500 ms) guards against a blocking open; O_NONBLOCK makes the read
    // return at once here, so reaching the assertions is the check.
    let fifo_store = store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default());
    assert_eq!(fifo_store.load().unwrap(), json!({ "count": 0 }));
    assert!(fifo_store.loaded_from_corrupt_file().unwrap());

    fs::remove_file(&canonical).unwrap();
    let target = dir.join("actual.json");
    fs::write(&target, r#"{"count":4}"#).unwrap();
    std::os::unix::fs::symlink(&target, &canonical).unwrap();
    let symlink_store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions { preserve_corrupt_file: true, reject_corrupt_write: true, ..protected() },
    );
    assert_eq!(symlink_store.load().unwrap(), json!({ "count": 0 }));
    assert!(symlink_store.loaded_from_corrupt_file().unwrap());
    assert!(matches!(symlink_store.mutate(|d| set(d, "count", 5)).unwrap_err(), StoreError::CorruptWrite));
    assert!(fs::symlink_metadata(&canonical).unwrap().file_type().is_symlink());
    assert_eq!(parse(&target), json!({ "count": 4 }));
}

/// ts: DataStore recovers a crash-orphaned held file before loading defaults
#[test]
fn data_store_recovers_a_crash_orphaned_held_file_before_loading_defaults() {
    let dir = Scratch::new("aiden-ds-held-recovery-");
    fs::write(dir.join(".config.json.absent.00000000-0000-4000-8000-000000000008.held"), r#"{"count":7}"#).unwrap();
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default());

    assert_eq!(store.load().unwrap(), json!({ "count": 7 }));
    assert_eq!(parse(&dir.join("config.json")), json!({ "count": 7 }));
    assert!(!dir.names().iter().any(|n| n.starts_with("config.json.previous-") || n.ends_with(".held")));
}

/// ts: DataStore restores crash-held symlinks, FIFOs, and directories without following them
#[test]
fn data_store_restores_crash_held_symlinks_fifos_and_directories_without_following_them() {
    for kind in ["symlink", "fifo", "directory"] {
        let dir = Scratch::new(&format!("aiden-ds-held-{kind}-"));
        let held = dir.join(".config.json.absent.00000000-0000-4000-8000-000000000009.held");
        let canonical = dir.join("config.json");
        match kind {
            "symlink" => {
                let target = dir.join("external.json");
                fs::write(&target, r#"{"count":9}"#).unwrap();
                std::os::unix::fs::symlink(&target, &held).unwrap();
            }
            "fifo" => mkfifo(&held),
            _ => {
                fs::create_dir_all(held.join("nested")).unwrap();
                fs::write(held.join("nested").join("sentinel.txt"), "untouched").unwrap();
            }
        }
        let store = store_at(
            &dir,
            "config.json",
            json!({ "count": 0 }),
            DataStoreOptions { preserve_corrupt_file: true, reject_corrupt_write: true, ..protected() },
        );

        assert_eq!(store.load().unwrap(), json!({ "count": 0 }));
        assert!(store.loaded_from_corrupt_file().unwrap());
        assert!(matches!(store.mutate(|d| set(d, "count", 1)).unwrap_err(), StoreError::CorruptWrite));
        let info = fs::symlink_metadata(&canonical).unwrap();
        match kind {
            "symlink" => assert!(info.file_type().is_symlink()),
            "fifo" => assert!(info.file_type().is_fifo()),
            _ => {
                assert!(info.is_dir());
                assert_eq!(read(&canonical.join("nested").join("sentinel.txt")), "untouched");
            }
        }
    }
}

/// ts: DataStore retains process-lifetime predecessors without imposing a write-count limit
#[test]
fn data_store_retains_process_lifetime_predecessors_without_imposing_a_write_count_limit() {
    let dir = Scratch::new("aiden-ds-predecessor-bound-");
    let file = dir.join("config.json");
    fs::write(&file, "{\"count\":0}\n").unwrap();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions { reject_unsafe_write: true, ..protected() },
    );
    store.load().unwrap();
    for count in 1..=64 {
        store.mutate(|d| set(d, "count", count)).unwrap();
    }
    assert_eq!(count_of(&parse(&file)), 64.0);
    assert_eq!(dir.names().iter().filter(|n| n.ends_with(".previous")).count(), 64);
}

/// ts: DataStore preserves an old-descriptor edit after multiple later app writes
#[test]
fn data_store_preserves_an_old_descriptor_edit_after_multiple_later_app_writes() {
    let dir = Scratch::new("aiden-ds-predecessor-conflict-");
    let file = dir.join("config.json");
    fs::write(&file, "{\"count\":0}\n").unwrap();
    let handle = Mutex::new(fs::File::options().read(true).write(true).open(&file).unwrap());
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), protected());

    for count in 1..=3 {
        store.mutate(|d| set(d, "count", count)).unwrap();
    }
    rewrite_through(&handle, r#"{"count":99,"lateExternal":true}"#);

    assert_eq!(count_of(&parse(&file)), 3.0);
    let relaunched = store_at(&dir, "config.json", json!({ "count": 0 }), protected());
    assert_eq!(relaunched.load().unwrap(), json!({ "count": 3 }));
    let conflict = conflicts(&dir);
    assert_eq!(conflict.len(), 1);
    assert_eq!(parse(&dir.join(&conflict[0])), json!({ "count": 99, "lateExternal": true }));
}

/// ts: DataStore removes an unchanged crash-held predecessor when canonical data exists
#[test]
fn data_store_removes_an_unchanged_crash_held_predecessor_when_canonical_data_exists() {
    let dir = Scratch::new("aiden-ds-held-cleanup-");
    let old = r#"{"count":1}"#;
    let hash = sha256_hex(old.as_bytes());
    fs::write(dir.join(&format!(".config.json.{hash}.00000000-0000-4000-8000-000000000008.held")), old).unwrap();
    fs::write(dir.join("config.json"), r#"{"count":2}"#).unwrap();
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default());

    assert_eq!(store.load().unwrap(), json!({ "count": 2 }));
    assert_eq!(dir.names(), ["config.json"]);
}

/// ts: DataStore preserves a changed crash-held predecessor as a conflict
#[test]
fn data_store_preserves_a_changed_crash_held_predecessor_as_a_conflict() {
    let dir = Scratch::new("aiden-ds-held-conflict-");
    let expected = r#"{"count":1}"#;
    let edited = r#"{"count":9,"external":true}"#;
    let hash = sha256_hex(expected.as_bytes());
    fs::write(dir.join(&format!(".config.json.{hash}.00000000-0000-4000-8000-000000000008.held")), edited).unwrap();
    fs::write(dir.join("config.json"), r#"{"count":2}"#).unwrap();
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default());

    assert_eq!(store.load().unwrap(), json!({ "count": 2 }));
    let conflict = conflicts(&dir);
    assert_eq!(conflict.len(), 1);
    assert_eq!(read(&dir.join(&conflict[0])), edited);
}

/// ts: DataStore.reload waits for an in-flight initial load before reading newer bytes
#[test]
fn data_store_reload_waits_for_an_in_flight_initial_load_before_reading_newer_bytes() {
    let dir = Scratch::new("aiden-ds-load-reload-race-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"count":1}"#).unwrap();
    let (first_read, release) = (Gate::new(), Gate::new());
    let commits = Arc::new(AtomicUsize::new(0));
    let (hook_read, hook_release, hook_commits) = (first_read.clone(), release.clone(), commits.clone());
    let store = Arc::new(store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            before_load_commit: Some(Arc::new(move || {
                if hook_commits.fetch_add(1, Ordering::SeqCst) == 0 {
                    hook_read.open();
                    hook_release.wait();
                }
                Ok(())
            })),
            ..Default::default()
        },
    ));

    let initial = {
        let store = store.clone();
        std::thread::spawn(move || store.load())
    };
    first_read.wait();
    fs::write(&file, r#"{"count":2}"#).unwrap();
    let reload_started = Arc::new(AtomicBool::new(false));
    let reload = {
        let (store, started) = (store.clone(), reload_started.clone());
        std::thread::spawn(move || {
            started.store(true, Ordering::SeqCst);
            store.reload()
        })
    };
    while !reload_started.load(Ordering::SeqCst) {
        std::thread::yield_now();
    }
    release.open();

    assert_eq!(initial.join().unwrap().unwrap(), json!({ "count": 1 }));
    assert!(reload.join().unwrap().unwrap());
    assert_eq!(store.load().unwrap(), json!({ "count": 2 }));
}

/// ts: DataStore.reload on a missing file yields the default value
#[test]
fn data_store_reload_on_a_missing_file_yields_the_default_value() {
    let dir = Scratch::new("aiden-ds-reload-gone-");
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default());
    store.save(json!({ "count": 5 }), &|| true).unwrap();
    fs::remove_file(dir.join("config.json")).unwrap();
    assert!(store.reload().unwrap());
    assert_eq!(count_of(&store.load().unwrap()), 0.0);
}

/// ts: DataStore.save replaces the file by rename and leaves no staging file
#[test]
fn data_store_save_replaces_the_file_by_rename_and_leaves_no_staging_file() {
    let dir = Scratch::new("aiden-ds-atomic-");
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default());
    store.save(json!({ "count": 1 }), &|| true).unwrap();
    store.save(json!({ "count": 2 }), &|| true).unwrap();
    assert_eq!(dir.names(), ["config.json"]);
    assert_eq!(parse(&dir.join("config.json")), json!({ "count": 2 }));
}

/// ts: DataStore.save leaves no staging file behind when the write is rejected
#[test]
fn data_store_save_leaves_no_staging_file_behind_when_the_write_is_rejected() {
    let dir = Scratch::new("aiden-ds-atomic-fail-");
    let store = store_at(&dir, "config.json", json!({ "count": 0 }), DataStoreOptions::default());
    store.save(json!({ "count": 1 }), &|| true).unwrap();
    assert!(store.save(json!({ "count": 2 }), &|| false).is_err());
    assert_eq!(dir.names(), ["config.json"]);
    assert_eq!(parse(&dir.join("config.json")), json!({ "count": 1 }));
}

/// ts: DataStore.update throws when isCurrent() reports the document is stale
#[test]
fn data_store_update_throws_when_is_current_reports_the_document_is_stale() {
    let dir = Scratch::new("aiden-ds-stale-");
    let store = store_at(&dir, "state.json", json!({ "n": 0 }), DataStoreOptions::default());
    store.load().unwrap();
    let error = store.update(|d| set(d, "n", 1), &|| false, None).unwrap_err();
    assert!(error.to_string().to_lowercase().contains("renderer document is no longer active"));
}

/// ts: DataStore rechecks renderer ownership immediately before protected publication
#[test]
fn data_store_rechecks_renderer_ownership_immediately_before_protected_publication() {
    let dir = Scratch::new("aiden-ds-owner-before-publish-");
    let file = dir.join("config.json");
    let original = r#"{"count":1}"#;
    fs::write(&file, original).unwrap();
    let current = Arc::new(AtomicBool::new(true));
    let hook_current = current.clone();
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            before_protected_publish: Some(Arc::new(move || {
                hook_current.store(false, Ordering::SeqCst);
                Ok(())
            })),
            ..protected()
        },
    );
    let error = store.update(|d| set(d, "count", 2), &|| current.load(Ordering::SeqCst), None).unwrap_err();
    assert!(error.to_string().contains("renderer document is no longer active"));
    assert_eq!(read(&file), original);
}

/// ts: DataStore.update serializes concurrent transactions in arrival order
#[test]
fn data_store_update_serializes_concurrent_transactions_in_arrival_order() {
    let dir = Scratch::new("aiden-ds-serial-");
    let store = Arc::new(store_at(&dir, "state.json", json!({ "log": [] }), DataStoreOptions::default()));
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let gates = [Gate::new(), Gate::new(), Gate::new()];
    let mut handles = Vec::new();
    for (i, (name, entry)) in [("u1", "a"), ("u2", "b"), ("u3", "c")].into_iter().enumerate() {
        let (thread_store, thread_order, gate) = (store.clone(), order.clone(), gates[i].clone());
        handles.push(std::thread::spawn(move || {
            thread_store.mutate(|d| {
                thread_order.lock().unwrap().push(format!("{name}-start"));
                gate.wait();
                d.as_object_mut().unwrap().get_mut("log").unwrap().as_array_mut().unwrap().push(entry.into());
                thread_order.lock().unwrap().push(format!("{name}-end"));
                Ok(())
            })
        }));
        // Each call arrives before the next is made, as in the TS sequence of update() calls.
        if i == 0 {
            while order.lock().unwrap().is_empty() {
                std::thread::yield_now();
            }
        } else {
            while store.queued_writers() < i as u64 {
                std::thread::yield_now();
            }
        }
    }
    let mut handles = handles.into_iter();
    for gate in &gates {
        gate.open();
        handles.next().unwrap().join().unwrap().unwrap();
    }
    assert_eq!(*order.lock().unwrap(), ["u1-start", "u1-end", "u2-start", "u2-end", "u3-start", "u3-end"]);
    assert_eq!(store.load().unwrap().get("log").unwrap(), &json!(["a", "b", "c"]));
}

fn failing_once_dir_sync(flag: Arc<AtomicBool>) -> aiden_fs::store::DirectorySync {
    Arc::new(move |_| {
        if flag.swap(false, Ordering::SeqCst) {
            return Err(std::io::Error::other("injected directory sync failure"));
        }
        Ok(())
    })
}

/// ts: DataStore keeps a published value when the directory fsync after the rename fails
#[test]
fn data_store_keeps_a_published_value_when_the_directory_fsync_after_the_rename_fails() {
    let dir = Scratch::new("aiden-ds-dir-sync-failure-");
    let file = dir.join("state.json");
    let fail = Arc::new(AtomicBool::new(false));
    let store = store_at(
        &dir,
        "state.json",
        json!({ "a": 0, "b": 0 }),
        DataStoreOptions { sync_directory: Some(failing_once_dir_sync(fail.clone())), ..Default::default() },
    );
    store.load().unwrap();

    fail.store(true, Ordering::SeqCst);
    let error = store.mutate(|d| set(d, "a", 1)).unwrap_err();
    assert!(error.to_string().contains("injected directory sync failure"));
    assert_eq!(parse(&file), json!({ "a": 1, "b": 0 }));
    assert_eq!(store.load().unwrap(), json!({ "a": 1, "b": 0 }));

    store.mutate(|d| set(d, "b", 2)).unwrap();
    assert_eq!(parse(&file), json!({ "a": 1, "b": 2 }));
}

/// ts: protected DataStore keeps accepting writes after a directory fsync fails post-publication
#[test]
fn protected_data_store_keeps_accepting_writes_after_a_directory_fsync_fails_post_publication() {
    let dir = Scratch::new("aiden-ds-protected-dir-sync-failure-");
    let file = dir.join("config.json");
    fs::write(&file, r#"{"count":1}"#).unwrap();
    let fail = Arc::new(AtomicBool::new(false));
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions {
            reject_external_changes: true,
            sync_directory: Some(failing_once_dir_sync(fail.clone())),
            ..Default::default()
        },
    );
    store.load().unwrap();

    fail.store(true, Ordering::SeqCst);
    let error = store.mutate(|d| set(d, "count", 2)).unwrap_err();
    assert!(error.to_string().contains("injected directory sync failure"));
    assert_eq!(parse(&file), json!({ "count": 2 }));

    store.mutate(|d| set(d, "count", 3)).unwrap();
    assert_eq!(parse(&file), json!({ "count": 3 }));
    assert_eq!(store.load().unwrap(), json!({ "count": 3 }));
}

/// ts: DataStore recovery leaves dotted sibling held and previous files untouched
#[test]
fn data_store_recovery_leaves_dotted_sibling_held_and_previous_files_untouched() {
    let dir = Scratch::new("aiden-ds-dotted-recovery-");
    let mut names: Vec<String> = ["held", "previous"]
        .iter()
        .map(|suffix| format!(".config.json.json.absent.00000000-0000-4000-8000-000000000004.{suffix}"))
        .collect();
    let payload = r#"{"count":7}"#;
    for name in &names {
        fs::write(dir.join(name), payload).unwrap();
    }
    let store = store_at(
        &dir,
        "config.json",
        json!({ "count": 0 }),
        DataStoreOptions { reject_unsafe_write: true, ..Default::default() },
    );
    assert_eq!(store.load().unwrap(), json!({ "count": 0 }));
    names.sort();
    assert_eq!(dir.names(), names);
    for name in &names {
        assert_eq!(read(&dir.join(name)), payload);
    }
}
