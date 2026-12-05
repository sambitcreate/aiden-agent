//! port-of: main/services/portable-config-core.roundtrip.test.ts

use std::fs;
use std::sync::{Arc, Mutex};

use aiden_config::normalize::empty_portable_config;
use aiden_config::{Migration, StoreHooks};
use aiden_fs::{DataStore, DataStoreOptions};
use aiden_json::{Value, json};

use crate::support::Base;

/// Who observed a publication, and the previous and next documents it saw.
type Observations = Arc<Mutex<Vec<(&'static str, Option<Value>, Value)>>>;

fn populated() -> Value {
    json!({
        "providers": [{
            "id": "custom-vllm",
            "kind": "openai",
            "label": "vLLM",
            "artwork": {
                "mimeType": "image/png",
                "dataBase64": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
            },
            "baseUrl": "http://10.0.0.4:8000/v1",
            "needsKey": false,
            "deployment": "local"
        }],
        "providerIdAliases": { "legacy": "custom-vllm" },
        "mcpServers": [{ "id": "fs", "name": "Filesystem", "transport": "stdio", "command": "mcp-fs", "enabled": true }],
        "skills": [{ "id": "s", "name": "S", "description": "d", "instructions": "i", "enabled": true }]
    })
}

fn with_key(mut doc: Value, key: &str, value: Value) -> Value {
    doc.as_object_mut().unwrap().insert(key, value);
    doc
}

fn portable_store() -> (Base, aiden_config::PortableConfigStores) {
    let base = Base::new("aiden-roundtrip-");
    let stores = base.stores();
    assert_eq!(stores.ensure_migrated(), Migration::Complete);
    (base, stores)
}

fn read(path: &std::path::Path) -> String {
    fs::read_to_string(path).unwrap()
}

/// ts: a save round-trips through disk unchanged
#[test]
fn a_save_round_trips_through_disk_unchanged() {
    let (base, stores) = portable_store();
    stores.portable.save(populated(), &|| true).unwrap();
    assert_eq!(aiden_json::parse(&read(&base.portable_file())).unwrap(), populated());
    assert_eq!(stores.portable.load().unwrap(), populated());
}

/// ts: portable publication fences observe the previous and next MCP configuration
#[test]
fn portable_publication_fences_observe_the_previous_and_next_mcp_configuration() {
    let base = Base::new("aiden-roundtrip-fence-");
    let observations: Observations = Arc::default();
    let (app, external) = (observations.clone(), observations.clone());
    let stores = base.stores_with(StoreHooks {
        before_portable_write_publish: Some(Arc::new(move |previous: Option<&Value>, next: &Value| {
            app.lock().unwrap().push(("app", previous.cloned(), next.clone()));
            Ok(())
        })),
        before_portable_external_cache_commit: Some(Arc::new(move |previous: Option<&Value>, next: &Value| {
            external.lock().unwrap().push(("external", previous.cloned(), next.clone()));
            Ok(())
        })),
        ..Default::default()
    });
    stores.ensure_migrated();
    let initial = stores.portable.load().unwrap();
    stores.portable.save(populated(), &|| true).unwrap();
    let externally_edited = with_key(populated(), "mcpServers", json!([]));
    fs::write(base.portable_file(), format!("{}\n", aiden_json::to_string_pretty(&externally_edited))).unwrap();
    stores.portable.reload().unwrap();

    let changed: Vec<_> = observations
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, previous, next)| previous.as_ref().is_some_and(|p| p.get("mcpServers") != next.get("mcpServers")))
        .cloned()
        .collect();
    assert_eq!(changed, vec![("app", Some(initial), populated()), ("external", Some(populated()), externally_edited)]);
}

/// ts: the file is written pretty-printed so it can be edited by hand
#[test]
fn the_file_is_written_pretty_printed_so_it_can_be_edited_by_hand() {
    let (base, stores) = portable_store();
    stores.portable.save(populated(), &|| true).unwrap();
    let raw = read(&base.portable_file());
    assert!(raw.starts_with("{\n  \"providers\": [\n"), "two-space indent");
    assert!(raw.ends_with("}\n"), "trailing newline");
}

/// ts: reload picks up an edit made outside the app
#[test]
fn reload_picks_up_an_edit_made_outside_the_app() {
    let (base, stores) = portable_store();
    stores.portable.load().unwrap();
    fs::write(base.portable_file(), aiden_json::to_string_pretty(&populated())).unwrap();
    assert!(stores.portable.reload().unwrap(), "reports the change");
    assert_eq!(stores.portable.load().unwrap(), populated());
}

/// ts: reload reports no change when the file is untouched
#[test]
fn reload_reports_no_change_when_the_file_is_untouched() {
    let (_base, stores) = portable_store();
    stores.portable.save(populated(), &|| true).unwrap();
    assert!(!stores.portable.reload().unwrap());
    assert!(!stores.portable.reload().unwrap());
}

/// ts: a rewrite with identical contents is not reported as a change
#[test]
fn a_rewrite_with_identical_contents_is_not_reported_as_a_change() {
    let (base, stores) = portable_store();
    stores.portable.save(populated(), &|| true).unwrap();
    fs::write(base.portable_file(), format!("{}\n", aiden_json::to_string_pretty(&populated()))).unwrap();
    assert!(!stores.portable.reload().unwrap());
}

/// ts: reload falls back to defaults when the user deletes the file
#[test]
fn reload_falls_back_to_defaults_when_the_user_deletes_the_file() {
    let (base, stores) = portable_store();
    stores.portable.save(populated(), &|| true).unwrap();
    fs::remove_file(base.portable_file()).unwrap();
    assert!(stores.portable.reload().unwrap());
    assert_eq!(stores.portable.load().unwrap(), empty_portable_config());
}

/// ts: reload leaves the last good value in place when the file becomes invalid
#[test]
fn reload_leaves_the_last_good_value_in_place_when_the_file_becomes_invalid() {
    let (base, stores) = portable_store();
    stores.portable.save(populated(), &|| true).unwrap();
    fs::write(base.portable_file(), "{ broken").unwrap();
    stores.portable.reload().ok();
    assert_eq!(stores.portable.load().unwrap(), empty_portable_config());
}

/// ts: reload is serialized behind an in-flight update
#[test]
fn reload_is_serialized_behind_an_in_flight_update() {
    let (_base, stores) = portable_store();
    let stores = Arc::new(stores);
    let order: Arc<Mutex<Vec<&str>>> = Arc::default();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let update = {
        let (stores, order) = (stores.clone(), order.clone());
        std::thread::spawn(move || {
            stores
                .portable
                .mutate(|draft| {
                    draft.as_object_mut().unwrap().insert("skills", populated().get("skills").unwrap().clone());
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    order.lock().unwrap().push("update");
                    Ok(())
                })
                .unwrap();
        })
    };
    started_rx.recv().unwrap();
    let reload = {
        let (stores, order) = (stores.clone(), order.clone());
        std::thread::spawn(move || {
            stores.portable.reload().unwrap();
            order.lock().unwrap().push("reload");
        })
    };
    while stores.portable.queued_writers() < 1 {
        std::thread::yield_now();
    }
    release_tx.send(()).unwrap();
    update.join().unwrap();
    reload.join().unwrap();
    assert_eq!(*order.lock().unwrap(), ["update", "reload"]);
}

/// ts: an external edit during an update aborts the stale write and remains on disk
#[test]
fn an_external_edit_during_an_update_aborts_the_stale_write_and_remains_on_disk() {
    let (base, stores) = portable_store();
    let edited = aiden_json::to_string_pretty(&with_key(populated(), "skills", json!([])));
    let error = stores
        .portable
        .mutate(|draft| {
            draft.as_object_mut().unwrap().insert("mcpServers", populated().get("mcpServers").unwrap().clone());
            fs::write(base.portable_file(), &edited).unwrap();
            Ok(())
        })
        .unwrap_err();
    assert!(error.to_string().contains("changed outside"), "{error}");
    stores.portable.reload().unwrap();
    assert_eq!(read(&base.portable_file()), edited);
    assert_eq!(stores.portable.load().unwrap(), aiden_json::parse(&read(&base.portable_file())).unwrap());
}

/// ts: writes retain process-lifetime predecessors for descriptor recovery
#[test]
fn writes_retain_process_lifetime_predecessors_for_descriptor_recovery() {
    let (base, stores) = portable_store();
    let previous_count = |names: &[String]| names.iter().filter(|n| n.ends_with(".previous")).count();
    let names = || -> Vec<String> {
        fs::read_dir(base.portable_root())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    };
    let before = previous_count(&names());
    stores.portable.save(populated(), &|| true).unwrap();
    stores
        .portable
        .mutate(|draft| {
            draft.as_object_mut().unwrap().insert("skills", json!([]));
            Ok(())
        })
        .unwrap();
    let entries = names();
    assert!(
        entries.iter().all(|n| !n.ends_with(".tmp") && !n.ends_with(".held") && !n.contains(".conflict-")),
        "{entries:?}"
    );
    assert_eq!(previous_count(&entries), before + 2);
}

/// ts: a concurrent DataStore on the same file sees a whole document, never a partial one
#[test]
fn a_concurrent_data_store_on_the_same_file_sees_a_whole_document_never_a_partial_one() {
    let base = Base::new("aiden-atomic-");
    let root = base.path().to_path_buf();
    let writer =
        Arc::new(DataStore::at("config.json", empty_portable_config(), root.clone(), DataStoreOptions::default()));
    writer.save(populated(), &|| true).unwrap();
    std::thread::scope(|s| {
        let mut readers = Vec::new();
        for _ in 0..20 {
            let writer = writer.clone();
            s.spawn(move || writer.save(with_key(populated(), "skills", json!([])), &|| true).unwrap());
            let root = root.clone();
            readers.push(s.spawn(move || {
                DataStore::at("config.json", empty_portable_config(), root, DataStoreOptions::default()).load().unwrap()
            }));
        }
        for reader in readers {
            assert_eq!(reader.join().unwrap().get("providers"), populated().get("providers"));
        }
    });
}
