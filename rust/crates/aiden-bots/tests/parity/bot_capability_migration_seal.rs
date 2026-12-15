//! port-of: main/services/bot-capability-migration-seal.test.ts

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use aiden_bots::{BOT_CAPABILITY_MIGRATION_SEAL_FILE, BotCapabilityMigrationSeal, BotCapabilityMigrationSealOptions};
use aiden_json::{Value, parse};
use tempfile::TempDir;

/// ts: migration seal is independent, private, durable, and strict
#[test]
fn migration_seal_is_independent_private_durable_and_strict() {
    let root = TempDir::new().unwrap();
    let seal = BotCapabilityMigrationSeal::new(
        BotCapabilityMigrationSealOptions::new({
            let root = root.path().to_path_buf();
            move || root.clone()
        })
        .with_now(|| 7),
    );
    assert_eq!(seal.is_sealed().unwrap(), false);
    seal.seal().unwrap();
    assert_eq!(seal.is_sealed().unwrap(), true);
    seal.seal().unwrap();
    let file = root.path().join(BOT_CAPABILITY_MIGRATION_SEAL_FILE);
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let parsed = parse(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(parsed, parse(r#"{"version":1,"sealedAt":7}"#).unwrap());

    fs::write(&file, "{}").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(seal.is_sealed().unwrap_err().to_string().contains("seal is invalid"));
}

/// ts: migration seal rejects symlink substitution
#[test]
fn migration_seal_rejects_symlink_substitution() {
    let root = TempDir::new().unwrap();
    let target = root.path().join("target.json");
    let value: Value = parse(r#"{"version":1,"sealedAt":1}"#).unwrap();
    fs::write(&target, aiden_json::to_string(&value)).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&target, root.path().join(BOT_CAPABILITY_MIGRATION_SEAL_FILE)).unwrap();
    let seal = BotCapabilityMigrationSeal::at(root.path());
    assert!(seal.is_sealed().unwrap_err().to_string().contains("private regular file"));
}

/// Rust-only: a link in place of the root is refused before anything is changed, so the folder it
/// points at keeps its own permissions.
#[test]
fn a_linked_seal_root_never_changes_its_targets_permissions() {
    let outer = TempDir::new().unwrap();
    let target = outer.path().join("shared");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    symlink(&target, outer.path().join("root")).unwrap();
    let error = BotCapabilityMigrationSeal::at(outer.path().join("root")).seal().unwrap_err();
    assert_eq!(error.to_string(), "Bot capability migration seal root is not a private directory.");
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o755);
}
