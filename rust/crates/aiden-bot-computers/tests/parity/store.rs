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
        BotComputerGuestDriverRecord { version: "0.36.0".to_owned(), home: "/Users/lume".to_owned(), uid: 501 };
    let parsed = parse_bot_computers_state(&json!({
        "setup": { "baseBuild": "25G83", "guestDriver": driver },
        "computers": {
            "ada": { "vmName": format!("aiden-bot-{}", "a".repeat(16)), "baseBuild": "25G83", "createdAt": 1, "guestDriver": driver },
            "bea": { "vmName": format!("aiden-bot-{}", "b".repeat(16)), "baseBuild": "25G83", "createdAt": 2, "guestDriver": { "version": "0.36.0", "home": "/var/root", "uid": 501 } },
            "cy": { "vmName": format!("aiden-bot-{}", "c".repeat(16)), "baseBuild": "25G83", "createdAt": 3, "guestDriver": { "version": "latest", "home": "/Users/lume", "uid": 501 } },
        },
    }));
    assert_eq!(parsed.setup.guest_driver, Some(driver.clone()));
    assert_eq!(parsed.computers["ada"].guest_driver, Some(driver.clone()));
    assert_eq!(parsed.computers["bea"].guest_driver, None);
    assert_eq!(parsed.computers["cy"].guest_driver, None);
    assert_eq!(parse_bot_computers_state(&json!({ "setup": { "guestDriver": driver } })).setup.guest_driver, None);
}
