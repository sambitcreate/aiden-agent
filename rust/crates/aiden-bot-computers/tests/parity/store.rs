//! port-of: main/services/bot-computers/store.test.ts

use aiden_bot_computers::shared::BotComputersSettings;
use aiden_bot_computers::store::{
    BotComputerGuestDriverRecord, BotComputerRecord, BotComputersStore, parse_bot_computers_state,
};
use serde_json::{Value, json};

/// ts: state round-trips through an owner-only file and concurrent updates all land
#[tokio::test]
async fn state_round_trips_through_an_owner_only_file_and_concurrent_updates_all_land() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bot-computers").join("state.json");
    let store = BotComputersStore::new(&file);
    assert_eq!(store.read().await.unwrap().settings, BotComputersSettings { max_running: 2, idle_stop_minutes: 10 });

    let futures: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .enumerate()
        .map(|(index, bot_id)| {
            let store = store.clone();
            async move {
                store
                    .update(move |state| {
                        state.computers.insert(
                            bot_id.to_owned(),
                            BotComputerRecord {
                                vm_name: format!("aiden-bot-{}", index.to_string().repeat(16)),
                                base_build: "25G83".to_owned(),
                                created_at: index as u64,
                                last_used_at: None,
                                guest_driver: None,
                            },
                        );
                    })
                    .await
                    .unwrap();
            }
        })
        .collect();
    for f in futures {
        f.await;
    }
    let state = store.read().await.unwrap();
    let mut keys: Vec<String> = state.computers.keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, vec!["a", "b", "c"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(raw["version"], 1);
}

/// ts: a damaged file keeps what is valid and drops foreign VM names and bad settings
#[tokio::test]
async fn a_damaged_file_keeps_what_is_valid_and_drops_foreign_vm_names_and_bad_settings() {
    let parsed = parse_bot_computers_state(&json!({
        "settings": { "maxRunning": 5, "idleStopMinutes": 15 },
        "setup": { "baseBuild": "25G83", "ipswPath": "relative.ipsw" },
        "computers": {
            "good": { "vmName": "aiden-bot-0123456789abcdef", "baseBuild": "25G83", "createdAt": 1, "lastUsedAt": 2 },
            "foreign": { "vmName": "my-own-vm", "baseBuild": "25G83", "createdAt": 1 },
            "broken": "nope",
        },
    }));
    assert_eq!(parsed.settings, BotComputersSettings { max_running: 2, idle_stop_minutes: 15 });
    assert_eq!(parsed.setup.base_build.as_deref(), Some("25G83"));
    assert_eq!(parsed.setup.ipsw_path, None);
    assert_eq!(parsed.computers.keys().cloned().collect::<Vec<_>>(), vec!["good"]);

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json");
    std::fs::write(&file, "{not json").unwrap();
    let store = BotComputersStore::new(&file);
    assert!(store.read().await.unwrap().computers.is_empty());
}

/// ts: the guest driver flag is kept for a base and its computers only when it is well formed
#[test]
fn the_guest_driver_flag_is_kept_for_a_base_and_its_computers_only_when_it_is_well_formed() {
    let driver =
        BotComputerGuestDriverRecord { version: "0.38.0".to_owned(), home: "/Users/lume".to_owned(), uid: 501 };
    let parsed = parse_bot_computers_state(&json!({
        "setup": { "baseBuild": "25G83", "guestDriver": driver },
        "computers": {
            "ada": { "vmName": format!("aiden-bot-{}", "a".repeat(16)), "baseBuild": "25G83", "createdAt": 1, "guestDriver": driver },
            "bea": { "vmName": format!("aiden-bot-{}", "b".repeat(16)), "baseBuild": "25G83", "createdAt": 2, "guestDriver": { "version": "0.38.0", "home": "/var/root", "uid": 501 } },
            "cy": { "vmName": format!("aiden-bot-{}", "c".repeat(16)), "baseBuild": "25G83", "createdAt": 3, "guestDriver": { "version": "latest", "home": "/Users/lume", "uid": 501 } },
        },
    }));
    assert_eq!(parsed.setup.guest_driver, Some(driver.clone()));
    assert_eq!(parsed.computers["ada"].guest_driver, Some(driver.clone()));
    assert_eq!(parsed.computers["bea"].guest_driver, None);
    assert_eq!(parsed.computers["cy"].guest_driver, None);
    assert_eq!(parse_bot_computers_state(&json!({ "setup": { "guestDriver": driver } })).setup.guest_driver, None);
}

/// What Aiden 0.80 writes once it has moved Bot computers to Linux, plus fields it doesn't know.
pub(crate) fn linux_state() -> Value {
    json!({
        "version": 1,
        "settings": { "maxRunning": 3, "idleStopMinutes": 15, "defaultComputerMode": "dedicated", "later": 1 },
        "setup": {
            "guestOs": "linux", "baseBuild": "20261123-2671", "baseVersion": "13",
            "guestDriver": { "version": "0.38.0", "home": "/home/aiden-bot", "uid": 1000 },
            "later": [1]
        },
        "vms": {
            "shared": { "id": "shared", "name": "Shared computer", "kind": "shared", "vmName": "aiden-vm-shared",
                "baseBuild": "20261123-2671", "createdAt": 10, "later": true },
            "aiden-bot-0123456789abcdef": { "id": "aiden-bot-0123456789abcdef", "name": "Research", "kind": "dedicated",
                "vmName": "aiden-bot-0123456789abcdef", "baseBuild": "", "createdAt": 20,
                "migratedFromMacos": true, "legacyOwnerBotId": "cyd" }
        },
        "assignments": { "ada": "shared", "ben": "shared", "cyd": "aiden-bot-0123456789abcdef" },
        "computers": {
            "ada": { "vmName": "aiden-vm-shared", "baseBuild": "20261123-2671", "createdAt": 10 },
            "ben": { "vmName": "aiden-vm-shared", "baseBuild": "20261123-2671", "createdAt": 10 },
            "cyd": { "vmName": "aiden-bot-0123456789abcdef", "baseBuild": "", "createdAt": 20, "migratedFromMacos": true }
        },
        "macosMigration": { "freedBytes": 58_000_000_000_u64, "pendingMigrationNotes": ["cyd", "ada"] },
        "later": { "kept": true }
    })
}

fn saved(file: &std::path::Path) -> Value {
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

/// rust-only: a change this version makes leaves everything the Linux version recorded as it was
#[tokio::test]
async fn a_change_keeps_what_the_linux_version_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json");
    std::fs::write(&file, linux_state().to_string()).unwrap();
    let store = BotComputersStore::new(&file);
    let state = store.update(|state| state.settings.idle_stop_minutes = 30).await.unwrap();
    assert!(state.linux_computers);
    assert_eq!(state.settings, BotComputersSettings { max_running: 3, idle_stop_minutes: 30 });
    let mut expected = linux_state();
    expected["settings"]["idleStopMinutes"] = json!(30);
    assert_eq!(saved(&file), expected);

    store.forget_linux_assignment("ada").await.unwrap();
    expected["assignments"].as_object_mut().unwrap().remove("ada");
    expected["computers"].as_object_mut().unwrap().remove("ada");
    expected["macosMigration"]["pendingMigrationNotes"] = json!(["cyd"]);
    assert_eq!(saved(&file), expected, "Ben still uses the shared computer");

    assert!(store.clear().await.is_err(), "the Linux computers would be left with no record");
    assert_eq!(saved(&file), expected);
}

/// rust-only: entries and fields this version can't read survive a change to the others
#[tokio::test]
async fn a_change_keeps_entries_it_could_not_read_and_removes_what_it_removed() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json");
    let ada = json!({ "vmName": "aiden-bot-0123456789abcdef", "baseBuild": "25G83", "createdAt": 1, "later": 2 });
    let before = json!({
        "version": 1, "settings": {}, "setup": { "baseBuild": "25G83", "later": 1 },
        "computers": { "ada": ada, "foreign": { "vmName": "my-own-vm" } }
    });
    std::fs::write(&file, before.to_string()).unwrap();
    let store = BotComputersStore::new(&file);
    assert!(!store.read().await.unwrap().linux_computers);
    let update = |state: &mut aiden_bot_computers::store::BotComputersState| {
        state.computers["ada"].last_used_at = Some(9);
        state.setup.base_build = None;
    };
    store.update(update).await.unwrap();
    let after = saved(&file);
    assert_eq!(after["setup"], json!({ "later": 1 }));
    assert_eq!(after["computers"]["ada"]["later"], 2);
    assert_eq!(after["computers"]["ada"]["lastUsedAt"], 9);
    assert_eq!(after["computers"]["foreign"], json!({ "vmName": "my-own-vm" }));
}

/// rust-only: every trace the Linux version leaves counts, even with nothing set up in it
#[test]
fn any_trace_of_the_linux_version_is_recognised() {
    for state in [
        json!({ "vms": {} }),
        json!({ "assignments": {} }),
        json!({ "macosMigration": { "freedBytes": 0 } }),
        json!({ "settings": { "defaultComputerMode": "shared" } }),
        json!({ "setup": { "guestOs": "linux" } }),
        json!({ "setup": { "baseBuild": "20261123-2671" } }),
        json!({ "computers": { "ada": { "vmName": "aiden-vm-shared", "baseBuild": "25G83", "createdAt": 1 } } }),
        json!({ "version": 2 }),
    ] {
        assert!(parse_bot_computers_state(&state).linux_computers, "{state}");
    }
    let legacy = json!({ "version": 1, "settings": { "maxRunning": 1 }, "setup": { "baseBuild": "25G83" } });
    assert!(!parse_bot_computers_state(&legacy).linux_computers);
}

/// rust-only: a state file with an unknown version is never written
#[tokio::test]
async fn a_state_file_from_an_unknown_version_is_never_written() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json");
    let text = r#"{"version":2,"computers":{"ada":7}}"#;
    std::fs::write(&file, text).unwrap();
    let store = BotComputersStore::new(&file);
    assert!(store.update(|state| state.settings.max_running = 1).await.is_err());
    assert!(store.forget_linux_assignment("ada").await.is_err());
    assert!(store.clear().await.is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

/// rust-only: a damaged file is copied aside before a change replaces it (main's store does the same)
#[tokio::test]
async fn a_damaged_file_is_backed_up_before_it_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json");
    std::fs::write(&file, "{corrupt json!!!").unwrap();
    let store = BotComputersStore::new(&file);
    store.update(|state| state.settings.max_running = 1).await.unwrap();
    assert_eq!(store.read().await.unwrap().settings.max_running, 1);
    let backups: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("state.json.corrupt-"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), "{corrupt json!!!");
}
