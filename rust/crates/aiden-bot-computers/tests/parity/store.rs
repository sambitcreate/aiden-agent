//! port-of: main/services/bot-computers/store.test.ts
//! What Bot computers record between launches.

use std::path::Path;

use aiden_bot_computers::shared::{BotComputerDefaultMode, BotComputerKind, BotComputersSettings};
use aiden_bot_computers::store::{
    BotComputerGuestDriverRecord, BotComputerGuestOs, BotComputerVmRecord, BotComputersMacosMigrationRecord,
    BotComputersStore, parse_bot_computers_state,
};
use serde_json::{Value, json};

const BUILD: &str = "20261123-2671";

fn saved(file: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

fn settings(
    max_running: u8,
    idle_stop_minutes: u32,
    default_computer_mode: BotComputerDefaultMode,
) -> BotComputersSettings {
    BotComputersSettings { max_running, idle_stop_minutes, default_computer_mode }
}

fn dedicated(vm_name: &str, created_at: u64) -> BotComputerVmRecord {
    BotComputerVmRecord {
        id: vm_name.to_owned(),
        name: "Computer".to_owned(),
        kind: BotComputerKind::Dedicated,
        vm_name: vm_name.to_owned(),
        base_build: BUILD.to_owned(),
        created_at,
        last_used_at: None,
        guest_driver: None,
        migrated_from_macos: false,
        legacy_owner_bot_id: None,
    }
}

/// What main writes once it has moved Bot computers to Linux, plus fields nobody knows yet.
fn state_with_unknown_fields() -> Value {
    json!({
        "version": 1,
        "settings": { "maxRunning": 3, "idleStopMinutes": 15, "defaultComputerMode": "dedicated", "later": 1 },
        "setup": {
            "guestOs": "linux", "baseBuild": BUILD, "baseVersion": "13",
            "guestDriver": { "version": "0.84.1", "home": "/home/lume", "uid": 1000 },
            "later": [1]
        },
        "vms": {
            "shared": { "id": "shared", "name": "Shared computer", "kind": "shared", "vmName": "aiden-vm-shared",
                "baseBuild": BUILD, "createdAt": 10, "later": true },
            "aiden-bot-0123456789abcdef": { "id": "aiden-bot-0123456789abcdef", "name": "Research", "kind": "dedicated",
                "vmName": "aiden-bot-0123456789abcdef", "baseBuild": "", "createdAt": 20,
                "migratedFromMacos": true, "legacyOwnerBotId": "cyd" }
        },
        "assignments": { "ada": "shared", "ben": "shared", "cyd": "aiden-bot-0123456789abcdef" },
        "computers": {
            "ada": { "vmName": "aiden-vm-shared", "baseBuild": BUILD, "createdAt": 10 },
            "ben": { "vmName": "aiden-vm-shared", "baseBuild": BUILD, "createdAt": 10 },
            "cyd": { "vmName": "aiden-bot-0123456789abcdef", "baseBuild": "", "createdAt": 20, "migratedFromMacos": true }
        },
        "macosMigration": { "freedBytes": 58_000_000_000_u64, "pendingMigrationNotes": ["cyd", "ada"] },
        "later": { "kept": true }
    })
}

/// ts: state round-trips through an owner-only file and concurrent updates all land
#[tokio::test]
async fn state_round_trips_through_an_owner_only_file_and_concurrent_updates_all_land() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bot-computers").join("state.json");
    let store = BotComputersStore::new(&file);
    assert_eq!(store.read().await.unwrap().settings, settings(2, 10, BotComputerDefaultMode::Shared));

    let add = |index: u64, bot_id: &'static str| {
        let vm = dedicated(&format!("aiden-bot-{}", index.to_string().repeat(16)), index);
        store.update(move |state| {
            state.assignments.insert(bot_id.to_owned(), vm.id.clone());
            state.vms.insert(vm.id.clone(), vm);
        })
    };
    let (a, b, c) = tokio::join!(add(0, "a"), add(1, "b"), add(2, "c"));
    for updated in [a, b, c] {
        updated.unwrap();
    }
    let state = store.read().await.unwrap();
    assert_eq!((state.vms.len(), state.assignments.len()), (3, 3));
    let mut bots: Vec<&String> = state.computers.keys().collect();
    bots.sort();
    assert_eq!(bots, ["a", "b", "c"], "older versions still find every Bot's computer");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(saved(&file)["version"], 1);
}

/// ts: a damaged file keeps what is valid and drops foreign VM names and bad settings
#[tokio::test]
async fn a_damaged_file_keeps_what_is_valid_and_drops_foreign_vm_names_and_bad_settings() {
    let parsed = parse_bot_computers_state(&json!({
        "settings": { "maxRunning": 5, "idleStopMinutes": 15, "defaultComputerMode": "invalid" },
        "setup": { "baseBuild": "25G83", "ipswPath": "relative.ipsw" },
        "computers": {
            "good": { "vmName": "aiden-bot-0123456789abcdef", "baseBuild": "25G83", "createdAt": 1, "lastUsedAt": 2 },
            "foreign": { "vmName": "my-own-vm", "baseBuild": "25G83", "createdAt": 1 },
            "broken": "nope",
        },
    }));
    assert_eq!(parsed.settings, settings(2, 15, BotComputerDefaultMode::Shared));
    assert_eq!(parsed.setup.base_build.as_deref(), Some("25G83"));
    assert_eq!(parsed.setup.ipsw_path, None);
    assert_eq!(parsed.computers.keys().collect::<Vec<_>>(), ["good"]);
    assert_eq!(parsed.assignments["good"], "aiden-bot-0123456789abcdef");
    assert_eq!(parsed.vms["aiden-bot-0123456789abcdef"].kind, BotComputerKind::Dedicated);

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json");
    std::fs::write(&file, "{not json").unwrap();
    assert!(BotComputersStore::new(&file).read().await.unwrap().computers.is_empty());
}

/// ts: shared and dedicated VMs with multiple assignments round-trip and drop dangling assignments
#[test]
fn bots_share_a_computer_or_have_their_own_and_a_missing_computer_is_nobodys() {
    let parsed = parse_bot_computers_state(&json!({
        "settings": { "maxRunning": 3, "idleStopMinutes": 15, "defaultComputerMode": "dedicated" },
        "setup": { "guestOs": "linux", "baseBuild": BUILD },
        "vms": {
            "shared": { "id": "shared", "name": "Shared computer", "kind": "shared", "vmName": "aiden-vm-shared",
                "baseBuild": BUILD, "createdAt": 10 },
            "vm-abc123": { "id": "vm-abc123", "name": "Research Linux", "kind": "dedicated",
                "vmName": "aiden-vm-0123456789abcdef", "baseBuild": BUILD, "createdAt": 20 },
        },
        "assignments": { "ada": "shared", "ben": "shared", "cyd": "vm-abc123", "ghost": "vm-missing" },
    }));
    assert_eq!(parsed.settings.default_computer_mode, BotComputerDefaultMode::Dedicated);
    assert_eq!(parsed.bots_on("shared"), ["ada", "ben"]);
    assert_eq!(parsed.computer_of("cyd").unwrap().name, "Research Linux");
    assert!(parsed.computer_of("ghost").is_none());
    let mirrored: Vec<(&str, &str)> =
        parsed.computers.iter().map(|(bot_id, entry)| (bot_id.as_str(), entry.vm_name.as_str())).collect();
    assert_eq!(
        mirrored,
        [("ada", "aiden-vm-shared"), ("ben", "aiden-vm-shared"), ("cyd", "aiden-vm-0123456789abcdef")]
    );
}

/// ts: the guest driver flag is kept for a base and its computers only when it is well formed
#[test]
fn the_guest_driver_is_kept_for_a_base_and_its_computers_only_when_it_is_well_formed() {
    for (home, uid) in [("/Users/aiden", 501), ("/home/lume", 1000)] {
        let driver = BotComputerGuestDriverRecord { version: "0.84.1".to_owned(), home: home.to_owned(), uid };
        let entry = |digit: &str, guest_driver: Value| {
            json!({ "vmName": format!("aiden-bot-{}", digit.repeat(16)), "baseBuild": BUILD, "createdAt": 1,
                "guestDriver": guest_driver })
        };
        let parsed = parse_bot_computers_state(&json!({
            "setup": { "guestOs": "linux", "baseBuild": BUILD, "guestDriver": driver },
            "computers": {
                "ada": entry("a", json!(driver)),
                "bea": entry("b", json!({ "version": "0.84.1", "home": "/var/root", "uid": uid })),
                "cy": entry("c", json!({ "version": "latest", "home": home, "uid": uid })),
            },
        }));
        assert_eq!(parsed.setup.guest_os, Some(BotComputerGuestOs::Linux));
        assert_eq!(parsed.setup.guest_driver.as_ref(), Some(&driver));
        assert_eq!(parsed.computers["ada"].guest_driver.as_ref(), Some(&driver));
        assert_eq!(parsed.computers["bea"].guest_driver, None);
        assert_eq!(parsed.computers["cy"].guest_driver, None);
        let no_base = parse_bot_computers_state(&json!({ "setup": { "guestDriver": driver } }));
        assert_eq!(no_base.setup.guest_driver, None, "without a base there is no driver");
    }
}

/// main: the guest driver flag is kept for a base and its computers only when it is well formed (the migration half)
#[test]
fn the_removal_of_macos_computers_is_remembered() {
    let parsed = parse_bot_computers_state(&json!({
        "settings": { "maxRunning": 4, "idleStopMinutes": 10 },
        "computers": {
            "migrated": { "vmName": format!("aiden-bot-{}", "e".repeat(16)), "baseBuild": "", "createdAt": 5,
                "migratedFromMacos": true },
        },
        "macosMigration": { "completedAt": 1_700_000_000_000_u64, "freedBytes": 58_000_000_000_u64,
            "noticeDismissed": false, "pendingMigrationNotes": ["cyd", "constructor", "cyd", 7, "ada"] },
    }));
    assert_eq!(parsed.settings.max_running, 4);
    let migrated = &parsed.computers["migrated"];
    assert!(migrated.migrated_from_macos);
    assert_eq!(migrated.base_build, "", "the Bot has a computer that isn't made yet");
    assert_eq!(
        parsed.macos_migration,
        Some(BotComputersMacosMigrationRecord {
            completed_at: Some(1_700_000_000_000),
            freed_bytes: 58_000_000_000,
            notice_dismissed: false,
            pending_secret_cleanup: false,
            pending_migration_notes: vec!["cyd".to_owned(), "ada".to_owned()],
        })
    );

    let migration = |value: Value| parse_bot_computers_state(&json!({ "macosMigration": value })).macos_migration;
    assert!(migration(json!({ "completedAt": 1, "freedBytes": 0, "noticeDismissed": true })).unwrap().notice_dismissed);
    assert_eq!(migration(json!({ "completedAt": -1, "freedBytes": 0 })), None);
}

/// ts: store rejects reserved base VM names and prototype keys, deduplicates legacy VMs, and backs up corrupt JSON
/// main: store rejects reserved base VM names and prototype keys, deduplicates legacy VMs, and backs up corrupt JSON (the entries)
#[test]
fn entries_that_name_the_base_another_vm_or_an_unsafe_key_are_left_out() {
    let vm = |vm_name: &str, name: &str| json!({ "name": name, "kind": "dedicated", "vmName": vm_name, "baseBuild": BUILD, "createdAt": 1 });
    let parsed = parse_bot_computers_state(&json!({
        "vms": {
            "constructor": vm("aiden-vm-0123456789abcdef", "Evil"),
            "tolocalestring": vm("aiden-vm-2222222222222222", "Bad"),
            "vm-base": vm("aiden-base", "Base"),
            "vm-staging": vm("aiden-base-next", "Staging"),
            "vm-foreign": vm("my-own-vm", "Mine"),
            "vm-takes-shared": vm("aiden-vm-shared", "Shared"),
            "shared": vm("aiden-vm-0123456789abcdef", "Wrong VM"),
            "vm-good": vm("aiden-vm-fedcba9876543210", "Evil\u{202e}VM"),
            "vm-again": vm("aiden-vm-fedcba9876543210", "Same VM")
        },
        "assignments": { "ada": "vm-good", "ben": "constructor", "cyd": "vm-base", "toLocaleString": "vm-good" }
    }));
    assert_eq!(parsed.vms.keys().collect::<Vec<_>>(), ["vm-good"]);
    assert_eq!(parsed.vms["vm-good"].name, "Dedicated computer", "a name that hides characters is replaced");
    assert_eq!(parsed.assignments.keys().collect::<Vec<_>>(), ["ada"]);
}

/// main: store rejects reserved base VM names and prototype keys, deduplicates legacy VMs, and backs up corrupt JSON (the older `computers`)
#[test]
fn a_file_an_older_version_rewrote_gives_every_bot_its_computer_back() {
    let entry = |vm_name: &str| json!({ "vmName": vm_name, "baseBuild": BUILD, "createdAt": 1 });
    let parsed = parse_bot_computers_state(&json!({ "computers": {
        "ada": entry("aiden-vm-shared"),
        "ben": entry("aiden-vm-shared"),
        "cyd": entry("aiden-bot-0000000000000001"),
        "dee": entry("aiden-bot-0000000000000002"),
        "eli": entry("aiden-bot-0000000000000001")
    } }));
    let shared = &parsed.vms["shared"];
    assert_eq!((shared.kind, shared.name.as_str()), (BotComputerKind::Shared, "Shared computer"));
    assert_eq!((shared.vm_name.as_str(), shared.legacy_owner_bot_id.as_deref()), ("aiden-vm-shared", None));
    assert_eq!(parsed.bots_on("shared"), ["ada", "ben"]);
    assert_eq!(parsed.bots_on("aiden-bot-0000000000000001"), ["cyd", "eli"], "one VM is one computer");
    assert_eq!(parsed.vms.len(), 3);
    assert_eq!(parsed.computer_of("cyd").unwrap().name, "Dedicated computer");
    assert_eq!(parsed.computer_of("dee").unwrap().name, "Dedicated computer 2");
    assert_eq!(parsed.computer_of("eli").unwrap().legacy_owner_bot_id.as_deref(), Some("cyd"));
}

/// main: store rejects reserved base VM names and prototype keys, deduplicates legacy VMs, and backs up corrupt JSON (the backup)
#[tokio::test]
async fn a_damaged_file_is_backed_up_before_it_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json");
    std::fs::write(&file, "{corrupt json!!!").unwrap();
    let store = BotComputersStore::new(&file);
    store.update(|state| state.settings.max_running = 3).await.unwrap();
    assert_eq!(store.read().await.unwrap().settings.max_running, 3);
    let backups: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("state.json.corrupt-"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), "{corrupt json!!!");
}

/// rust-only: a change leaves everything this version doesn't read as it was, and the older mirror
/// of the assignments follows
#[tokio::test]
async fn a_change_keeps_the_fields_it_doesnt_know() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json");
    let mut expected = state_with_unknown_fields();
    std::fs::write(&file, expected.to_string()).unwrap();
    let store = BotComputersStore::new(&file);
    store.update(|state| state.settings.idle_stop_minutes = 30).await.unwrap();
    expected["settings"]["idleStopMinutes"] = json!(30);
    assert_eq!(saved(&file), expected);

    store.update(|state| drop(state.assignments.shift_remove("ada"))).await.unwrap();
    for key in ["assignments", "computers"] {
        expected[key].as_object_mut().unwrap().remove("ada");
    }
    assert_eq!(saved(&file), expected, "Ben still uses the shared computer");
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
    assert!(store.clear().await.is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

/// rust-only: a save that fails leaves no half-written file beside the old one
#[tokio::test]
async fn a_failed_save_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bot-computers").join("state.json");
    let store = BotComputersStore::new(&file);
    store.update(|state| state.settings.max_running = 3).await.unwrap();
    let blocked = file.clone();
    // A folder with something in it can't be replaced by a file.
    let failed = store.update(move |state| {
        std::fs::remove_file(&blocked).unwrap();
        std::fs::create_dir_all(blocked.join("inside")).unwrap();
        state.settings.max_running = 4;
    });
    assert!(failed.await.is_err());
    let left: Vec<_> = std::fs::read_dir(file.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["state.json"]);
}
