//! Reads the Local Storage recorded from the Electron that Aiden ships.

use std::path::Path;

use aiden_profile::{ElectronLocalStorage, electron_device_id_salt};
use aiden_testkit::TempRoot;
use aiden_testkit::electron_profile::ElectronProfile;

const LOG: &str = "Local Storage/leveldb/000004.log";
const TABLE: &str = "Local Storage/leveldb/000003.ldb";

fn storage(user_data: &Path) -> Option<ElectronLocalStorage> {
    ElectronLocalStorage::read(user_data).ok()?
}

fn change(user_data: &Path, name: &str, change: impl FnOnce(&mut Vec<u8>)) -> std::io::Result<()> {
    let mut bytes = std::fs::read(user_data.join(name))?;
    change(&mut bytes);
    std::fs::write(user_data.join(name), bytes)
}

/// The recording has a table, writes over it and deletions in the log, Latin-1 and UTF-16 text,
/// and a value longer than a block of the log.
#[test]
fn every_entry_reads_as_electron_read_it_and_no_file_changes() {
    let root = TempRoot::new();
    let electron = ElectronProfile::recorded();
    electron.write_to(root.path());
    let storage = storage(root.path()).unwrap();
    let read: Vec<(&str, &str)> = storage.with_prefix("").collect();
    let recorded: Vec<(&str, &str)> =
        electron.local_storage.iter().map(|(key, value)| (key.as_str(), value.as_str().unwrap())).collect();
    assert_eq!(read, recorded);
    assert!(storage.get("aiden:composer-draft:chat-unicode").is_some_and(|draft| draft.contains("漢字 and 🎉")));
    assert_eq!(storage.get("aiden:composer-draft:chat-deleted"), None);
    assert_eq!(electron_device_id_salt(root.path()).as_deref(), Some("00112233445566778899AABBCCDDEEFF"));
    electron.assert_untouched(root.path());
}

#[test]
fn a_profile_electron_never_used_has_no_storage() {
    let root = TempRoot::new();
    assert!(ElectronLocalStorage::read(root.path()).unwrap().is_none());
    assert_eq!(electron_device_id_salt(root.path()), None);
}

/// A crash can cut off the last write: what was written before it stays.
#[test]
fn a_log_cut_off_in_its_last_write_keeps_the_earlier_ones() {
    let root = TempRoot::new();
    ElectronProfile::recorded().write_to(root.path());
    change(root.path(), LOG, |log| log.truncate(log.len() - 100)).unwrap();
    let storage = storage(root.path()).unwrap();
    assert_eq!(storage.get("aiden-agent.preferredEditorId"), Some("vscode"), "from the launch before");
    assert!(storage.get("aiden:composer-draft:chat-long").is_some(), "from the table");
    assert_eq!(storage.get("aiden-agent.sidebar-width"), Some("300"), "the last launch's 322 was cut off");
}

/// Half of a database could bring back what the person deleted, so nothing is taken.
#[test]
fn damaged_tables_and_unknown_manifests_are_refused() {
    for (name, at) in [(TABLE, 200), ("Local Storage/leveldb/CURRENT", 3)] {
        let root = TempRoot::new();
        ElectronProfile::recorded().write_to(root.path());
        change(root.path(), name, |bytes| bytes[at] ^= 0xff).unwrap();
        let error = ElectronLocalStorage::read(root.path()).unwrap_err().to_string();
        assert!(error.contains("is damaged"), "{name}: {error}");
    }
    let root = TempRoot::new();
    ElectronProfile::recorded().write_to(root.path());
    std::fs::remove_file(root.path().join(TABLE)).unwrap();
    assert!(ElectronLocalStorage::read(root.path()).is_err(), "a table is missing");
}
