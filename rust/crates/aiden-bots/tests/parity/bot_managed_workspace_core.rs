//! port-of: main/services/bot-managed-workspace-core.test.ts

use std::collections::VecDeque;
use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::thread;

use aiden_bots::managed_workspace::{
    BOT_MANAGED_HOME_RECEIPT_SUFFIX, BOT_MANAGED_HOME_RECEIPTS_DIRECTORY, BOT_MANAGED_HOMES_DIRECTORY,
    BOT_MANAGED_WORKSPACE_MANIFEST, BOT_MANAGED_WORKSPACE_VERSION, BotManagedHomeInspection,
    BotManagedHomeProvisioningReceipt, BotManagedHomeReceipt, BotManagedWorkspaceCore, BotManagedWorkspaceDocument,
    BotManagedWorkspaceError, BotManagedWorkspaceHandle, BotManagedWorkspaceReservation, BotManagedWorkspaceStorage,
    FileBotManagedWorkspaceStorage, FileBotManagedWorkspaceStorageOptions, bot_managed_home_directory_name,
    create_bot_managed_workspace_service,
};
use serde_json::{Value, json};
use tempfile::tempdir;

const WORKSPACE_A: &str = "10000000-0000-4000-8000-000000000001";
const WORKSPACE_B: &str = "20000000-0000-4000-8000-000000000002";

fn mode_bits(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o777
}

fn receipt_path(root: &Path, workspace_id: &str) -> PathBuf {
    root.join(BOT_MANAGED_HOME_RECEIPTS_DIRECTORY)
        .join(format!("{}{BOT_MANAGED_HOME_RECEIPT_SUFFIX}", bot_managed_home_directory_name(workspace_id).unwrap()))
}

fn list_names(path: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(path).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn workspace_uuid(index: usize) -> String {
    format!("30000000-0000-4000-8000-{index:012}")
}

/// ts: one private non-Git home is stable across chats, concurrency, and restart
#[test]
fn one_private_non_git_home_is_stable_across_chats_concurrency_and_restart() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let minted = Arc::new(Mutex::new(VecDeque::from([WORKSPACE_A.to_owned(), WORKSPACE_B.to_owned()])));
    let r1 = root.clone();
    let m1 = minted.clone();
    let service = Arc::new(create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
        Some(Box::new(|| 42)),
        Some(Box::new(move || m1.lock().unwrap().pop_front().unwrap())),
    ));
    let s1 = service.clone();
    let s2 = service.clone();
    let t1 = thread::spawn(move || s1.provision("bot-1", None).unwrap());
    let t2 = thread::spawn(move || s2.provision("bot-1", None).unwrap());
    let first = t1.join().unwrap();
    let concurrent = t2.join().unwrap();
    assert_eq!(concurrent, first);
    assert_eq!(first.workspace_id, WORKSPACE_A);
    assert_eq!(
        PathBuf::from(&first.home_path),
        fs::canonicalize(&root).unwrap().join("homes").join(format!("home-{WORKSPACE_A}"))
    );

    let r2 = root.clone();
    let restarted = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r2.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_B.to_owned())),
    );
    assert_eq!(restarted.resolve("bot-1").unwrap(), first);
    assert_eq!(restarted.provision("bot-1", None).unwrap(), first);
    assert_eq!(
        restarted.list_bindings().unwrap(),
        vec![BotManagedWorkspaceHandle { bot_id: "bot-1".into(), workspace_id: WORKSPACE_A.into(), created_at: 42 }]
    );
    assert_eq!(list_names(&root.join(BOT_MANAGED_HOMES_DIRECTORY)), vec![format!("home-{WORKSPACE_A}")]);
    assert_eq!(mode_bits(&root), 0o700);
    assert_eq!(mode_bits(&root.join(BOT_MANAGED_HOMES_DIRECTORY)), 0o700);
    assert_eq!(mode_bits(&root.join(BOT_MANAGED_HOME_RECEIPTS_DIRECTORY)), 0o700);
    assert_eq!(mode_bits(Path::new(&first.home_path)), 0o700);
    assert_eq!(mode_bits(&root.join(BOT_MANAGED_WORKSPACE_MANIFEST)), 0o600);
    assert_eq!(mode_bits(&receipt_path(&root, WORKSPACE_A)), 0o600);
    assert!(list_names(Path::new(&first.home_path)).is_empty());
    assert!(!Path::new(&first.home_path).join(".aiden-bot-home.json").exists());
    assert!(!Path::new(&first.home_path).join(".git").exists());
    assert!(!root.join("config.json").exists());

    let manifest_str = fs::read_to_string(root.join(BOT_MANAGED_WORKSPACE_MANIFEST)).unwrap();
    assert!(!manifest_str.contains(&dir.path().to_string_lossy().to_string()));
    let bindings_json = serde_json::to_string(&restarted.list_bindings().unwrap()).unwrap();
    assert!(!bindings_json.contains("homePath"));
    assert!(!bindings_json.contains("incarnation"));
}

/// ts: a remounted volume keeps the same owned home without rewriting its receipt
#[test]
fn a_remounted_volume_keeps_the_same_owned_home_without_rewriting_its_receipt() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_A.to_owned())),
    );
    let first = service.provision("bot-1", None).unwrap();
    let manifest_path = root.join(BOT_MANAGED_WORKSPACE_MANIFEST);
    let rpath = receipt_path(&root, WORKSPACE_A);
    let mut manifest: Value = serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let mut receipt: Value = serde_json::from_str(&fs::read_to_string(&rpath).unwrap()).unwrap();
    let prev_dev = (first.incarnation.device.parse::<u128>().unwrap() + 1).to_string();
    manifest["bindings"][0]["incarnation"]["device"] = json!(prev_dev);
    receipt["incarnation"]["device"] = json!(prev_dev);
    fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();
    fs::write(&rpath, serde_json::to_string(&receipt).unwrap()).unwrap();

    let r2 = root.clone();
    let restarted = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r2.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_B.to_owned())),
    );
    assert_eq!(restarted.resolve("bot-1").unwrap(), first);
    assert_eq!(restarted.revalidate(&first).unwrap(), first);
    let after_receipt: Value = serde_json::from_str(&fs::read_to_string(&rpath).unwrap()).unwrap();
    assert_eq!(after_receipt["incarnation"]["device"].as_str(), Some(prev_dev.as_str()));

    manifest["bindings"][0]["incarnation"]["device"] = json!(first.incarnation.device);
    fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();
    let r3 = root.clone();
    let inconsistent = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r3.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_B.to_owned())),
    );
    assert!(
        inconsistent.resolve("bot-1").unwrap_err().to_string().contains("does not match its private ownership record")
    );
}

/// ts: journal reconciliation after a remount publishes the receipt's durable token
#[test]
fn journal_reconciliation_after_a_remount_publishes_the_receipts_durable_token() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let reservation =
        BotManagedWorkspaceReservation { bot_id: "bot-1".into(), workspace_id: WORKSPACE_A.into(), created_at: 42 };
    let dir_name = bot_managed_home_directory_name(WORKSPACE_A).unwrap();
    let r1 = root.clone();
    let storage = FileBotManagedWorkspaceStorage::new(FileBotManagedWorkspaceStorageOptions {
        root: Box::new(move || r1.clone()),
        sync_directory: None,
    });
    let inspection = storage
        .create_home(
            &dir_name,
            &BotManagedHomeProvisioningReceipt {
                version: BOT_MANAGED_WORKSPACE_VERSION,
                bot_id: "bot-1".into(),
                workspace_id: WORKSPACE_A.into(),
                directory_name: dir_name.clone(),
                created_at: 42,
            },
        )
        .unwrap();
    let rpath = receipt_path(&root, WORKSPACE_A);
    let mut receipt: Value = serde_json::from_str(&fs::read_to_string(&rpath).unwrap()).unwrap();
    let prev_dev = (inspection.incarnation.device.parse::<u128>().unwrap() + 1).to_string();
    receipt["incarnation"]["device"] = json!(prev_dev);
    fs::write(&rpath, serde_json::to_string(&receipt).unwrap()).unwrap();

    let r2 = root.clone();
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r2.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_B.to_owned())),
    );
    let recovered = service.reconcile_provision(&reservation).unwrap();
    assert_eq!(recovered.incarnation, inspection.incarnation);
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(root.join(BOT_MANAGED_WORKSPACE_MANIFEST)).unwrap()).unwrap();
    assert_eq!(manifest["bindings"][0]["incarnation"], receipt["incarnation"]);
    assert_eq!(service.resolve("bot-1").unwrap(), recovered);
    assert_eq!(service.revalidate(&recovered).unwrap(), recovered);
}

/// ts: explicit journal reconciliation adopts only its exact reservation and stays idempotent
#[test]
fn explicit_journal_reconciliation_adopts_only_its_exact_reservation_and_stays_idempotent() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let reservation = BotManagedWorkspaceReservation {
        bot_id: "bot-recovery".into(),
        workspace_id: WORKSPACE_A.into(),
        created_at: 99,
    };
    let dir_name = bot_managed_home_directory_name(WORKSPACE_A).unwrap();
    let r1 = root.clone();
    let storage = FileBotManagedWorkspaceStorage::new(FileBotManagedWorkspaceStorageOptions {
        root: Box::new(move || r1.clone()),
        sync_directory: None,
    });
    storage
        .create_home(
            &dir_name,
            &BotManagedHomeProvisioningReceipt {
                version: BOT_MANAGED_WORKSPACE_VERSION,
                bot_id: "bot-recovery".into(),
                workspace_id: WORKSPACE_A.into(),
                directory_name: dir_name.clone(),
                created_at: 99,
            },
        )
        .unwrap();

    let service = BotManagedWorkspaceCore::new(
        Box::new(storage),
        Some(Box::new(|| 100)),
        Some(Box::new(|| WORKSPACE_B.to_owned())),
    );
    let recovered = service.reconcile_provision(&reservation).unwrap();
    assert_eq!(recovered.workspace_id, WORKSPACE_A);
    assert_eq!(service.reconcile_provision(&reservation).unwrap(), recovered);
    assert!(matches!(
        service
            .reconcile_provision(&BotManagedWorkspaceReservation { workspace_id: WORKSPACE_B.into(), ..reservation }),
        Err(BotManagedWorkspaceError::Conflict(_))
    ));
    assert_eq!(service.list_bindings().unwrap().len(), 1);
    assert_eq!(list_names(&root.join(BOT_MANAGED_HOMES_DIRECTORY)), vec![dir_name]);
}

struct FailingManifestWriteStorage(FileBotManagedWorkspaceStorage);
impl BotManagedWorkspaceStorage for FailingManifestWriteStorage {
    fn read_manifest(&self) -> Result<Option<Value>, BotManagedWorkspaceError> {
        self.0.read_manifest()
    }
    fn write_manifest(&self, _: &BotManagedWorkspaceDocument) -> Result<(), BotManagedWorkspaceError> {
        Err(BotManagedWorkspaceError::Storage("manifest unavailable".into()))
    }
    fn list_home_directory_names(&self) -> Result<Vec<String>, BotManagedWorkspaceError> {
        self.0.list_home_directory_names()
    }
    fn inspect_home(&self, d: &str) -> Result<Option<BotManagedHomeInspection>, BotManagedWorkspaceError> {
        self.0.inspect_home(d)
    }
    fn create_home(
        &self,
        d: &str,
        r: &BotManagedHomeProvisioningReceipt,
    ) -> Result<BotManagedHomeInspection, BotManagedWorkspaceError> {
        self.0.create_home(d, r)
    }
    fn remove_owned_empty_home(&self, d: &str, r: &BotManagedHomeReceipt) -> Result<bool, BotManagedWorkspaceError> {
        self.0.remove_owned_empty_home(d, r)
    }
    fn remove_owned_home(&self, d: &str, r: &BotManagedHomeReceipt) -> Result<(), BotManagedWorkspaceError> {
        self.0.remove_owned_home(d, r)
    }
    fn purge_removed_homes(&self) -> Result<(), BotManagedWorkspaceError> {
        self.0.purge_removed_homes()
    }
}

/// ts: failed publication rolls a new empty home back without recursive deletion
#[test]
fn failed_publication_rolls_a_new_empty_home_back_without_recursive_deletion() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let base = FileBotManagedWorkspaceStorage::new(FileBotManagedWorkspaceStorageOptions {
        root: Box::new(move || r1.clone()),
        sync_directory: None,
    });
    let service = BotManagedWorkspaceCore::new(
        Box::new(FailingManifestWriteStorage(base)),
        Some(Box::new(|| 1)),
        Some(Box::new(|| WORKSPACE_A.to_owned())),
    );
    assert!(service.provision("bot-rollback", None).unwrap_err().to_string().contains("manifest unavailable"));
    assert!(list_names(&root.join(BOT_MANAGED_HOMES_DIRECTORY)).is_empty());
    assert!(list_names(&root.join(BOT_MANAGED_HOME_RECEIPTS_DIRECTORY)).is_empty());
}

/// ts: rollback requires the pre-identity checkpoint and preserves a nonempty home
#[test]
fn rollback_requires_the_pre_identity_checkpoint_and_preserves_a_nonempty_home() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
        Some(Box::new(|| 7)),
        Some(Box::new(|| WORKSPACE_A.to_owned())),
    );
    let provisioned = service.provision("bot-draft", None).unwrap();
    assert!(matches!(
        service.rollback_provision("bot-draft", WORKSPACE_A, 7, true),
        Err(BotManagedWorkspaceError::Rollback(_))
    ));
    let artifact = Path::new(&provisioned.home_path).join("draft.txt");
    fs::write(&artifact, "keep me").unwrap();
    assert!(
        service.rollback_provision("bot-draft", WORKSPACE_A, 7, false).unwrap_err().to_string().contains("preserved")
    );
    assert_eq!(fs::read_to_string(&artifact).unwrap(), "keep me");
    assert_eq!(service.list_bindings().unwrap().len(), 1);

    fs::remove_file(&artifact).unwrap();
    service.rollback_provision("bot-draft", WORKSPACE_A, 7, false).unwrap();
    service.rollback_provision("bot-draft", WORKSPACE_A, 7, false).unwrap();
    assert!(service.list_bindings().unwrap().is_empty());
    assert!(!Path::new(&provisioned.home_path).exists());
}

/// ts: missing, corrupt, future, duplicate, and unbound state fails closed
#[test]
fn missing_corrupt_future_duplicate_and_unbound_state_fails_closed() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
        Some(Box::new(|| 5)),
        Some(Box::new(|| WORKSPACE_A.to_owned())),
    );
    let home = service.provision("bot-1", None).unwrap();
    let manifest_path = root.join(BOT_MANAGED_WORKSPACE_MANIFEST);
    let valid: Value = serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();

    fs::write(&manifest_path, "{bad").unwrap();
    assert!(service.resolve("bot-1").is_err());

    fs::write(&manifest_path, serde_json::to_string(&json!({ "version": 3, "bindings": valid["bindings"] })).unwrap())
        .unwrap();
    assert!(service.resolve("bot-1").unwrap_err().to_string().contains("version is unsupported"));

    fs::write(
        &manifest_path,
        serde_json::to_string(&json!({
            "version": BOT_MANAGED_WORKSPACE_VERSION,
            "bindings": [valid["bindings"][0], valid["bindings"][0]]
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(service.resolve("bot-1").unwrap_err().to_string().contains("duplicate homes"));

    fs::remove_file(&manifest_path).unwrap();
    assert!(service.resolve("bot-1").unwrap_err().to_string().contains("unbound or foreign home"));
    assert!(service.provision("bot-1", None).unwrap_err().to_string().contains("unbound or foreign home"));
    assert!(Path::new(&home.home_path).is_dir());
}

/// ts: traversal, symlinked roots, and substituted homes never resolve
#[test]
fn traversal_symlinked_roots_and_substituted_homes_never_resolve() {
    let dir = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let invalid = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_A.to_owned())),
    );
    assert!(matches!(invalid.provision("../escape", None), Err(BotManagedWorkspaceError::State(_))));

    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(outside.path(), root.join(BOT_MANAGED_HOMES_DIRECTORY)).unwrap();
    assert!(invalid.provision("bot-1", None).unwrap_err().to_string().contains("symbolic link"));
    fs::remove_file(root.join(BOT_MANAGED_HOMES_DIRECTORY)).unwrap();

    let r2 = root.clone();
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r2.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_A.to_owned())),
    );
    let home = service.provision("bot-1", None).unwrap();
    let sentinel = outside.path().join("sentinel.txt");
    fs::write(&sentinel, "outside").unwrap();
    fs::remove_dir_all(&home.home_path).unwrap();
    symlink(outside.path(), &home.home_path).unwrap();
    assert!(service.resolve("bot-1").unwrap_err().to_string().contains("not an owned directory"));
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "outside");
}

/// ts: an owned ordinary directory cannot replace a provisioned Bot home
#[test]
fn an_owned_ordinary_directory_cannot_replace_a_provisioned_bot_home() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_A.to_owned())),
    );
    let home = service.provision("bot-1", None).unwrap();
    let original = dir.path().join("original-owned-home");
    fs::rename(&home.home_path, &original).unwrap();
    fs::create_dir(&home.home_path).unwrap();
    fs::set_permissions(&home.home_path, fs::Permissions::from_mode(0o700)).unwrap();

    let r2 = root.clone();
    let restarted = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r2.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_B.to_owned())),
    );
    assert!(
        restarted.resolve("bot-1").unwrap_err().to_string().contains("replaced after its ownership receipt was issued")
    );
    assert!(original.is_dir());
    assert!(Path::new(&home.home_path).is_dir());
}

/// ts: fresh revalidation rejects a resolve-to-effect directory swap
#[test]
fn fresh_revalidation_rejects_a_resolve_to_effect_directory_swap() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_A.to_owned())),
    );
    let resolved = service.provision("bot-1", None).unwrap();
    assert_eq!(service.revalidate(&resolved).unwrap(), resolved);

    let original = dir.path().join("resolved-owned-home");
    fs::rename(&resolved.home_path, &original).unwrap();
    fs::create_dir(&resolved.home_path).unwrap();
    fs::set_permissions(&resolved.home_path, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        service
            .revalidate(&resolved)
            .unwrap_err()
            .to_string()
            .contains("replaced after its ownership receipt was issued")
    );
}

/// ts: owned directory and metadata permissions are repaired downward
#[test]
fn owned_directory_and_metadata_permissions_are_repaired_downward() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_A.to_owned())),
    );
    let home = service.provision("bot-1", None).unwrap();
    let manifest = root.join(BOT_MANAGED_WORKSPACE_MANIFEST);
    let receipt = receipt_path(&root, WORKSPACE_A);
    fs::set_permissions(&root, fs::Permissions::from_mode(0o777)).unwrap();
    fs::set_permissions(root.join(BOT_MANAGED_HOMES_DIRECTORY), fs::Permissions::from_mode(0o777)).unwrap();
    fs::set_permissions(root.join(BOT_MANAGED_HOME_RECEIPTS_DIRECTORY), fs::Permissions::from_mode(0o777)).unwrap();
    fs::set_permissions(&home.home_path, fs::Permissions::from_mode(0o777)).unwrap();
    fs::set_permissions(&manifest, fs::Permissions::from_mode(0o666)).unwrap();
    fs::set_permissions(&receipt, fs::Permissions::from_mode(0o666)).unwrap();

    service.resolve("bot-1").unwrap();
    assert_eq!(mode_bits(&root), 0o700);
    assert_eq!(mode_bits(&root.join(BOT_MANAGED_HOMES_DIRECTORY)), 0o700);
    assert_eq!(mode_bits(&root.join(BOT_MANAGED_HOME_RECEIPTS_DIRECTORY)), 0o700);
    assert_eq!(mode_bits(Path::new(&home.home_path)), 0o700);
    assert_eq!(mode_bits(&manifest), 0o600);
    assert_eq!(mode_bits(&receipt), 0o600);
}

/// ts: Bot delete erases a nonempty home, its receipt and binding, and leaves other Bots
#[test]
fn bot_delete_erases_a_nonempty_home_its_receipt_and_binding_and_leaves_other_bots() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let minted = Arc::new(Mutex::new(VecDeque::from([WORKSPACE_A.to_owned(), WORKSPACE_B.to_owned()])));
    let r1 = root.clone();
    let m1 = minted.clone();
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
        None,
        Some(Box::new(move || m1.lock().unwrap().pop_front().unwrap())),
    );
    let doomed = service.provision("bot-1", None).unwrap();
    let kept = service.provision("bot-2", None).unwrap();
    fs::create_dir(Path::new(&doomed.home_path).join("notes")).unwrap();
    fs::write(Path::new(&doomed.home_path).join("notes").join("memory.md"), "private").unwrap();
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, "keep me").unwrap();
    symlink(&outside, Path::new(&doomed.home_path).join("link")).unwrap();

    assert!(service.delete_home("bot-1").unwrap());
    assert!(!Path::new(&doomed.home_path).exists());
    assert!(!receipt_path(&root, WORKSPACE_A).exists());
    assert!(list_names(&root.join("removed")).is_empty());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "keep me");
    let ids: Vec<String> = service.list_bindings().unwrap().into_iter().map(|b| b.bot_id).collect();
    assert_eq!(ids, vec!["bot-2"]);
    assert_eq!(service.resolve("bot-2").unwrap().home_path, kept.home_path);
    assert!(service.resolve("bot-1").unwrap_err().to_string().contains("does not have a valid managed home"));
    assert!(!service.delete_home("bot-1").unwrap());

    let r2 = root.clone();
    create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r2.clone()), sync_directory: None },
        None,
        None,
    )
    .audit()
    .unwrap();
}

/// ts: a Bot home delete interrupted after the move or the receipt removal is retryable
#[test]
fn a_bot_home_delete_interrupted_after_the_move_or_the_receipt_removal_is_retryable() {
    for crash_after in ["move", "receipt"] {
        let dir = tempdir().unwrap();
        let root = dir.path().join("bot-private");
        let r1 = root.clone();
        let service = create_bot_managed_workspace_service(
            FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
            None,
            Some(Box::new(|| WORKSPACE_A.to_owned())),
        );
        let home = service.provision("bot-1", None).unwrap();
        fs::write(Path::new(&home.home_path).join("file.txt"), "content").unwrap();
        fs::create_dir_all(root.join("removed")).unwrap();
        fs::rename(&home.home_path, root.join("removed").join("crashed-home")).unwrap();
        if crash_after == "receipt" {
            fs::remove_file(receipt_path(&root, WORKSPACE_A)).unwrap();
        }

        let r2 = root.clone();
        let restarted = create_bot_managed_workspace_service(
            FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r2.clone()), sync_directory: None },
            None,
            None,
        );
        assert!(restarted.audit().is_err());
        assert!(restarted.delete_home("bot-1").unwrap());
        assert!(restarted.list_bindings().unwrap().is_empty());
        assert!(list_names(&root.join("removed")).is_empty());
        restarted.audit().unwrap();
    }
}

/// ts: Bot home delete refuses a directory that replaced the owned home
#[test]
fn bot_home_delete_refuses_a_directory_that_replaced_the_owned_home() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions { root: Box::new(move || r1.clone()), sync_directory: None },
        None,
        Some(Box::new(|| WORKSPACE_A.to_owned())),
    );
    let home = service.provision("bot-1", None).unwrap();
    let original = dir.path().join("original-owned-home");
    fs::rename(&home.home_path, &original).unwrap();
    fs::create_dir(&home.home_path).unwrap();
    fs::set_permissions(&home.home_path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(Path::new(&home.home_path).join("foreign.txt"), "not Aiden's").unwrap();

    assert!(service.delete_home("bot-1").unwrap_err().to_string().contains("replaced directory"));
    assert_eq!(fs::read_to_string(Path::new(&home.home_path).join("foreign.txt")).unwrap(), "not Aiden's");
    assert!(original.is_dir());
}

struct SpyInspectStorage {
    inner: FileBotManagedWorkspaceStorage,
    inspected: Arc<Mutex<Vec<String>>>,
}

impl BotManagedWorkspaceStorage for SpyInspectStorage {
    fn read_manifest(&self) -> Result<Option<Value>, BotManagedWorkspaceError> {
        self.inner.read_manifest()
    }
    fn write_manifest(&self, d: &BotManagedWorkspaceDocument) -> Result<(), BotManagedWorkspaceError> {
        self.inner.write_manifest(d)
    }
    fn list_home_directory_names(&self) -> Result<Vec<String>, BotManagedWorkspaceError> {
        self.inner.list_home_directory_names()
    }
    fn inspect_home(&self, d: &str) -> Result<Option<BotManagedHomeInspection>, BotManagedWorkspaceError> {
        self.inspected.lock().unwrap().push(d.to_owned());
        self.inner.inspect_home(d)
    }
    fn create_home(
        &self,
        d: &str,
        r: &BotManagedHomeProvisioningReceipt,
    ) -> Result<BotManagedHomeInspection, BotManagedWorkspaceError> {
        self.inner.create_home(d, r)
    }
    fn remove_owned_empty_home(&self, d: &str, r: &BotManagedHomeReceipt) -> Result<bool, BotManagedWorkspaceError> {
        self.inner.remove_owned_empty_home(d, r)
    }
    fn remove_owned_home(&self, d: &str, r: &BotManagedHomeReceipt) -> Result<(), BotManagedWorkspaceError> {
        self.inner.remove_owned_home(d, r)
    }
    fn purge_removed_homes(&self) -> Result<(), BotManagedWorkspaceError> {
        self.inner.purge_removed_homes()
    }
}

/// ts: resolve in a 50-Bot fleet inspects only the target Bot while full audits inspect all Bots
#[test]
fn resolve_in_a_50_bot_fleet_inspects_only_the_target_bot_while_full_audits_inspect_all_bots() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let base = FileBotManagedWorkspaceStorage::new(FileBotManagedWorkspaceStorageOptions {
        root: Box::new(move || r1.clone()),
        sync_directory: Some(Box::new(|_| Ok(()))),
    });
    let inspected = Arc::new(Mutex::new(Vec::<String>::new()));
    let next_id = Arc::new(AtomicUsize::new(0));
    let n1 = next_id.clone();
    let n2 = next_id.clone();
    let service = BotManagedWorkspaceCore::new(
        Box::new(SpyInspectStorage { inner: base, inspected: inspected.clone() }),
        Some(Box::new(move || 1_000 + n1.load(Ordering::SeqCst) as i64)),
        Some(Box::new(move || workspace_uuid(n2.fetch_add(1, Ordering::SeqCst) + 1))),
    );

    let mut provisioned = Vec::new();
    for i in 1..=50 {
        provisioned.push(service.provision(&format!("bot-{i}"), None).unwrap());
    }

    inspected.lock().unwrap().clear();
    let resolved = service.resolve("bot-25").unwrap();
    assert_eq!(resolved, provisioned[24]);
    assert_eq!(
        *inspected.lock().unwrap(),
        vec![bot_managed_home_directory_name(&provisioned[24].workspace_id).unwrap()]
    );

    inspected.lock().unwrap().clear();
    assert_eq!(service.provision("bot-25", None).unwrap(), provisioned[24]);
    // Main looks at all 50 (`bot-managed-workspace-core.ts:544`), so one missing home stops every Bot.
    assert_eq!(inspected.lock().unwrap().len(), 1);

    inspected.lock().unwrap().clear();
    assert_eq!(service.list_bindings().unwrap().len(), 50);
    assert_eq!(inspected.lock().unwrap().len(), 50);

    inspected.lock().unwrap().clear();
    service.audit().unwrap();
    assert_eq!(inspected.lock().unwrap().len(), 50);

    fs::remove_dir_all(&provisioned[5].home_path).unwrap();
    fs::remove_dir_all(&provisioned[35].home_path).unwrap();
    assert!(service.audit().unwrap_err().to_string().contains("incomplete and requires reconciliation"));
}

#[test]
fn a_missing_home_is_named_and_stops_no_new_one() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let service = create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions {
            root: Box::new(move || root.clone()),
            sync_directory: Some(Box::new(|_| Ok(()))),
        },
        None,
        None,
    );
    let lost = service.provision("bot-lost", None).unwrap();
    service.provision("bot-kept", None).unwrap();
    fs::remove_dir_all(&lost.home_path).unwrap();

    service.provision("bot-new", None).unwrap();
    let homes = service.inspect_homes().unwrap();
    let broken: Vec<_> =
        homes.iter().filter(|(_, problem)| problem.is_some()).map(|(home, _)| home.bot_id.as_str()).collect();
    assert_eq!((homes.len(), broken), (3, vec!["bot-lost"]));

    // The Bot can still be deleted.
    assert!(service.delete_home("bot-lost").unwrap());
    service.audit().unwrap();
}

struct Gate {
    open: Mutex<bool>,
    cvar: Condvar,
}

impl Gate {
    fn new() -> Self {
        Self { open: Mutex::new(false), cvar: Condvar::new() }
    }
    fn wait(&self) {
        let mut g = self.open.lock().unwrap();
        while !*g {
            g = self.cvar.wait(g).unwrap();
        }
    }
    fn release(&self) {
        let mut g = self.open.lock().unwrap();
        *g = true;
        self.cvar.notify_all();
    }
}

struct RwLockTestStorage {
    inner: FileBotManagedWorkspaceStorage,
    active_reads: Arc<AtomicUsize>,
    peak_reads: Arc<AtomicUsize>,
    shared_barrier: Arc<Mutex<Option<Arc<Barrier>>>>,
    reader1_entered: Arc<Gate>,
    reader1_gate: Arc<Mutex<Option<Arc<Gate>>>>,
    writer1_entered: Arc<Gate>,
    writer1_gate: Arc<Mutex<Option<Arc<Gate>>>>,
    events: Arc<Mutex<Vec<String>>>,
}

impl BotManagedWorkspaceStorage for RwLockTestStorage {
    fn read_manifest(&self) -> Result<Option<Value>, BotManagedWorkspaceError> {
        let cur = self.active_reads.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak_reads.fetch_max(cur, Ordering::SeqCst);
        let barrier = self.shared_barrier.lock().unwrap().clone();
        if let Some(b) = barrier {
            b.wait();
        }
        let res = self.inner.read_manifest();
        self.active_reads.fetch_sub(1, Ordering::SeqCst);
        res
    }
    fn write_manifest(&self, d: &BotManagedWorkspaceDocument) -> Result<(), BotManagedWorkspaceError> {
        self.inner.write_manifest(d)
    }
    fn list_home_directory_names(&self) -> Result<Vec<String>, BotManagedWorkspaceError> {
        self.inner.list_home_directory_names()
    }
    fn inspect_home(&self, d: &str) -> Result<Option<BotManagedHomeInspection>, BotManagedWorkspaceError> {
        if let Some(gate) = self.reader1_gate.lock().unwrap().take() {
            self.events.lock().unwrap().push("reader-1:inspect-enter".into());
            self.reader1_entered.release();
            gate.wait();
            self.events.lock().unwrap().push("reader-1:inspect-exit".into());
        }
        self.inner.inspect_home(d)
    }
    fn create_home(
        &self,
        d: &str,
        r: &BotManagedHomeProvisioningReceipt,
    ) -> Result<BotManagedHomeInspection, BotManagedWorkspaceError> {
        self.events.lock().unwrap().push(format!("create:{}:enter", r.bot_id));
        if let Some(gate) = self.writer1_gate.lock().unwrap().take() {
            self.writer1_entered.release();
            gate.wait();
        }
        let res = self.inner.create_home(d, r);
        self.events.lock().unwrap().push(format!("create:{}:exit", r.bot_id));
        res
    }
    fn remove_owned_home(&self, d: &str, r: &BotManagedHomeReceipt) -> Result<(), BotManagedWorkspaceError> {
        self.events.lock().unwrap().push(format!("delete:{}:enter", r.bot_id));
        let res = self.inner.remove_owned_home(d, r);
        self.events.lock().unwrap().push(format!("delete:{}:exit", r.bot_id));
        res
    }
    fn remove_owned_empty_home(&self, d: &str, r: &BotManagedHomeReceipt) -> Result<bool, BotManagedWorkspaceError> {
        self.inner.remove_owned_empty_home(d, r)
    }
    fn purge_removed_homes(&self) -> Result<(), BotManagedWorkspaceError> {
        self.inner.purge_removed_homes()
    }
}

/// ts: resolve and revalidate share read access while mutations wait for active readers and block new readers
#[test]
fn resolve_and_revalidate_share_read_access_while_mutations_wait_for_active_readers_and_block_new_readers() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let base = FileBotManagedWorkspaceStorage::new(FileBotManagedWorkspaceStorageOptions {
        root: Box::new(move || r1.clone()),
        sync_directory: Some(Box::new(|_| Ok(()))),
    });
    let active_reads = Arc::new(AtomicUsize::new(0));
    let peak_reads = Arc::new(AtomicUsize::new(0));
    let shared_barrier = Arc::new(Mutex::new(None));
    let reader1_entered = Arc::new(Gate::new());
    let reader1_gate_slot = Arc::new(Mutex::new(None));
    let writer1_entered = Arc::new(Gate::new());
    let writer1_gate_slot = Arc::new(Mutex::new(None));
    let events = Arc::new(Mutex::new(Vec::<String>::new()));

    let next_id = Arc::new(AtomicI64::new(0));
    let n1 = next_id.clone();
    let n2 = next_id.clone();
    let service = Arc::new(BotManagedWorkspaceCore::new(
        Box::new(RwLockTestStorage {
            inner: base,
            active_reads: active_reads.clone(),
            peak_reads: peak_reads.clone(),
            shared_barrier: shared_barrier.clone(),
            reader1_entered: reader1_entered.clone(),
            reader1_gate: reader1_gate_slot.clone(),
            writer1_entered: writer1_entered.clone(),
            writer1_gate: writer1_gate_slot.clone(),
            events: events.clone(),
        }),
        Some(Box::new(move || 2_000 + n1.load(Ordering::SeqCst))),
        Some(Box::new(move || workspace_uuid((n2.fetch_add(1, Ordering::SeqCst) + 1) as usize))),
    ));

    let bot1 = service.provision("bot-1", None).unwrap();
    let bot2 = service.provision("bot-2", None).unwrap();
    events.lock().unwrap().clear();

    // 1. Concurrent resolve + revalidate enter storage in parallel.
    peak_reads.store(0, Ordering::SeqCst);
    *shared_barrier.lock().unwrap() = Some(Arc::new(Barrier::new(2)));
    let s_a = service.clone();
    let s_b = service.clone();
    let bot1_c = bot1.clone();
    let t_a = thread::spawn(move || s_a.resolve("bot-2").unwrap());
    let t_b = thread::spawn(move || s_b.revalidate(&bot1_c).unwrap());
    assert_eq!(t_a.join().unwrap(), bot2);
    assert_eq!(t_b.join().unwrap(), bot1);
    *shared_barrier.lock().unwrap() = None;
    assert_eq!(peak_reads.load(Ordering::SeqCst), 2);

    // 2. Active reader blocks waiting writer; waiting writer blocks new readers.
    let r_gate = Arc::new(Gate::new());
    let w_gate = Arc::new(Gate::new());
    *reader1_gate_slot.lock().unwrap() = Some(r_gate.clone());
    *writer1_gate_slot.lock().unwrap() = Some(w_gate.clone());

    let s1 = service.clone();
    let ev1 = events.clone();
    let h_r1 = thread::spawn(move || {
        let res = s1.resolve("bot-1").unwrap();
        ev1.lock().unwrap().push("reader-1:done".into());
        res
    });
    reader1_entered.wait();

    let s2 = service.clone();
    let ev2 = events.clone();
    let h_w1 = thread::spawn(move || {
        let res = s2.provision("bot-3", None).unwrap();
        ev2.lock().unwrap().push("writer-1:done".into());
        res
    });
    thread::yield_now();

    assert_eq!(*events.lock().unwrap(), vec!["reader-1:inspect-enter"]);
    r_gate.release();
    h_r1.join().unwrap();
    writer1_entered.wait();

    let s3 = service.clone();
    let ev3 = events.clone();
    let h_ra = thread::spawn(move || {
        let res = s3.resolve("bot-1").unwrap();
        ev3.lock().unwrap().push("queued-reader-a:done".into());
        res
    });
    let s4 = service.clone();
    let ev4 = events.clone();
    let bot1_c2 = bot1.clone();
    let h_rb = thread::spawn(move || {
        let res = s4.revalidate(&bot1_c2).unwrap();
        ev4.lock().unwrap().push("queued-reader-b:done".into());
        res
    });
    thread::yield_now();

    w_gate.release();
    let bot3 = h_w1.join().unwrap();
    assert_eq!(bot3.bot_id, "bot-3");
    assert_eq!(h_ra.join().unwrap(), bot1);
    assert_eq!(h_rb.join().unwrap(), bot1);

    assert!(service.delete_home("bot-2").unwrap());
    let ev = events.lock().unwrap();
    let w1_done = ev.iter().position(|e| e == "writer-1:done").unwrap();
    let ra_done = ev.iter().position(|e| e == "queued-reader-a:done").unwrap();
    let rb_done = ev.iter().position(|e| e == "queued-reader-b:done").unwrap();
    let del_enter = ev.iter().position(|e| e == "delete:bot-2:enter").unwrap();
    assert!(w1_done < ra_done);
    assert!(w1_done < rb_done);
    assert!(ra_done < del_enter);
    assert!(rb_done < del_enter);
}

fn storage_at(root: &Path) -> FileBotManagedWorkspaceStorage {
    let root = root.to_path_buf();
    FileBotManagedWorkspaceStorage::new(FileBotManagedWorkspaceStorageOptions {
        root: Box::new(move || root.clone()),
        sync_directory: None,
    })
}

fn service_at(root: &Path) -> BotManagedWorkspaceCore {
    BotManagedWorkspaceCore::new(Box::new(storage_at(root)), Some(Box::new(|| 42)), {
        Some(Box::new(|| WORKSPACE_A.to_owned()))
    })
}

fn reservation() -> BotManagedWorkspaceReservation {
    BotManagedWorkspaceReservation { bot_id: "bot-1".into(), workspace_id: WORKSPACE_A.into(), created_at: 42 }
}

/// Rust-only: the file names and bytes are the ones the TypeScript app writes, so its Bot homes
/// survive the move to this app.
#[test]
fn the_private_files_match_the_typescript_layout() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let home = service_at(&root).provision("bot-1", None).unwrap();
    let (device, inode) = (&home.incarnation.device, &home.incarnation.inode);
    let binding =
        format!(r#""botId":"bot-1","workspaceId":"{WORKSPACE_A}","directoryName":"home-{WORKSPACE_A}","createdAt":42"#);
    let incarnation = format!(r#""incarnation":{{"device":"{device}","inode":"{inode}"}}"#);
    assert_eq!(
        fs::read_to_string(root.join("bot-managed-workspaces.json")).unwrap(),
        format!("{{\"version\":2,\"bindings\":[{{{binding},{incarnation}}}]}}\n")
    );
    let receipt = fs::read_to_string(root.join(format!("receipts/home-{WORKSPACE_A}.json"))).unwrap();
    assert_eq!(receipt, format!("{{\"version\":2,{binding},{incarnation}}}\n"));
}

/// Rust-only: reconciliation finishes an empty home whose receipt was never written, and refuses
/// one that already holds files or that another reservation owns.
#[test]
fn reconciliation_finishes_only_an_exact_empty_partial_provision() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let service = service_at(&root);
    service.audit().unwrap();
    let home = root.join(format!("homes/home-{WORKSPACE_A}"));
    fs::create_dir(&home).unwrap();
    fs::write(home.join("file.txt"), "unexpected").unwrap();
    let refusal = service.reconcile_provision(&reservation()).unwrap_err().to_string();
    assert_eq!(refusal, "Bot managed home recovery refused unexpected content.");
    assert!(home.join("file.txt").exists());

    fs::remove_file(home.join("file.txt")).unwrap();
    assert_eq!(service.reconcile_provision(&reservation()).unwrap().workspace_id, WORKSPACE_A);

    fs::remove_file(root.join(BOT_MANAGED_WORKSPACE_MANIFEST)).unwrap();
    let other = BotManagedWorkspaceReservation { created_at: 43, ..reservation() };
    let refusal = service.reconcile_provision(&other).unwrap_err().to_string();
    assert_eq!(refusal, "Bot managed home is owned by another lifecycle reservation.");
    assert!(home.is_dir());
}

/// Rust-only: names that could leave the private root, foreign entries, hard links and oversized
/// metadata are all refused.
#[test]
fn storage_refuses_foreign_names_links_and_oversized_metadata() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let service = service_at(&root);
    service.provision("bot-1", None).unwrap();
    let storage = storage_at(&root);
    for name in ["../receipts", "home-x", "", "home-../../escape"] {
        assert_eq!(storage.inspect_home(name).unwrap_err().to_string(), "Bot managed home directory name is invalid.");
    }

    let receipt = receipt_path(&root, WORKSPACE_A);
    let link = dir.path().join("second-link");
    fs::hard_link(&receipt, &link).unwrap();
    let refusal = service.resolve("bot-1").unwrap_err().to_string();
    assert_eq!(refusal, "Bot managed home is missing its private ownership receipt.");
    fs::remove_file(&link).unwrap();

    let foreign = root.join("receipts/notes.txt");
    fs::write(&foreign, "x").unwrap();
    let refusal = service.resolve("bot-1").unwrap_err().to_string();
    assert_eq!(refusal, "Bot managed receipt storage contains a foreign entry.");
    fs::remove_file(&foreign).unwrap();
    service.resolve("bot-1").unwrap();

    let manifest = root.join(BOT_MANAGED_WORKSPACE_MANIFEST);
    fs::write(&manifest, " ".repeat(256 * 1024 + 1)).unwrap();
    assert!(service.resolve("bot-1").unwrap_err().to_string().contains("oversized file"));
}

/// Rust-only: a delete without its receipt is refused and the home is kept.
#[test]
fn a_home_without_its_receipt_is_never_deleted() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let service = service_at(&root);
    let home = service.provision("bot-1", None).unwrap();
    fs::remove_file(receipt_path(&root, WORKSPACE_A)).unwrap();
    let refusal = service.delete_home("bot-1").unwrap_err().to_string();
    assert_eq!(refusal, "Bot managed home delete refused a home without its receipt.");
    assert!(Path::new(&home.home_path).is_dir());
}

/// Rust-only: an unsafe root is refused, and a failed directory sync is only a warning.
#[test]
fn unsafe_roots_are_refused_and_sync_failures_only_warn() {
    for (root, reason) in [("relative", "absolute private root"), ("/", "filesystem root")] {
        let refusal = service_at(Path::new(root)).resolve("bot-1").unwrap_err().to_string();
        assert!(refusal.contains(reason), "{refusal}");
    }
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let seen = warnings.clone();
    let storage = FileBotManagedWorkspaceStorage::new(FileBotManagedWorkspaceStorageOptions {
        root: Box::new(move || root.clone()),
        sync_directory: Some(Box::new(|_| Err("sync unavailable".to_owned()))),
    })
    .on_durability_warning(move |warning| seen.lock().unwrap().push(warning.to_owned()));
    let service = BotManagedWorkspaceCore::new(Box::new(storage), None, Some(Box::new(|| WORKSPACE_A.to_owned())));
    let home = service.provision("bot-1", None).unwrap();
    assert!(home.created_at > 1_600_000_000_000, "the default clock is the real one");
    assert!(warnings.lock().unwrap().iter().all(|warning| warning == "sync unavailable"));
    assert!(!warnings.lock().unwrap().is_empty());
}
