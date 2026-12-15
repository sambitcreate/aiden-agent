//! port-of: main/services/bot-capability-key-store.test.ts

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use aiden_bots::{BOT_CAPABILITY_OPAQUE_KEY_FILENAME, BotCapabilityOpaqueKeyStore, BotCapabilityOpaqueKeyStoreOptions};
use tempfile::TempDir;

fn temporary_root() -> TempDir {
    TempDir::new().unwrap()
}

/// ts: opaque capability key is stable, private, and copied at the boundary
#[test]
fn opaque_capability_key_is_stable_private_and_copied_at_the_boundary() {
    let root = temporary_root();
    let expected: Vec<u8> = (0..32u8).collect();
    let first = BotCapabilityOpaqueKeyStore::new(
        BotCapabilityOpaqueKeyStoreOptions::new({
            let root = root.path().to_path_buf();
            move || root.clone()
        })
        .with_random_key({
            let expected = expected.clone();
            move || expected.clone()
        }),
    );
    let mut loaded = first.load().unwrap();
    loaded[0] = 255;
    assert_eq!(first.load().unwrap(), expected);
    assert_eq!(fs::metadata(root.path()).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(
        fs::metadata(root.path().join(BOT_CAPABILITY_OPAQUE_KEY_FILENAME)).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let restarted = BotCapabilityOpaqueKeyStore::new(
        BotCapabilityOpaqueKeyStoreOptions::new({
            let root = root.path().to_path_buf();
            move || root.clone()
        })
        .with_random_key(|| vec![99; 32]),
    );
    assert_eq!(restarted.load().unwrap(), expected);
}

/// ts: corrupt key fails closed and is preserved
#[test]
fn corrupt_key_fails_closed_and_is_preserved() {
    let root = temporary_root();
    let file = root.path().join(BOT_CAPABILITY_OPAQUE_KEY_FILENAME);
    fs::write(&file, "short").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let store = BotCapabilityOpaqueKeyStore::at(root.path());
    assert!(store.load().unwrap_err().to_string().contains("invalid length"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "short");
}

/// ts: symlink key and unsafe roots are rejected
#[test]
fn symlink_key_and_unsafe_roots_are_rejected() {
    let root = temporary_root();
    let target = root.path().join("target");
    fs::write(&target, vec![0u8; 32]).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&target, root.path().join(BOT_CAPABILITY_OPAQUE_KEY_FILENAME)).unwrap();
    let store = BotCapabilityOpaqueKeyStore::at(root.path());
    assert!(store.load().unwrap_err().to_string().contains("private regular file"));
    let unsafe_root = BotCapabilityOpaqueKeyStore::at(".");
    assert!(unsafe_root.load().unwrap_err().to_string().contains("absolute private root"));
}

/// Rust-only: a link in place of the root is refused before anything is changed, so the folder it
/// points at keeps its own permissions.
#[test]
fn a_linked_root_never_changes_its_targets_permissions() {
    let outer = temporary_root();
    let target = outer.path().join("shared");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    symlink(&target, outer.path().join("root")).unwrap();
    let error = BotCapabilityOpaqueKeyStore::at(outer.path().join("root")).load().unwrap_err();
    assert_eq!(error.to_string(), "Bot capability key root is not a private directory.");
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
}
