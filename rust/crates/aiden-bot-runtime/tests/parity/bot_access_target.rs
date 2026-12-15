//! port-of: main/services/bot-runtime/bot-access-target.test.ts

use std::os::unix::fs::{MetadataExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_access_target::{
    BotAccessAlways, BotAccessAlwaysReason, BotAccessFilesystem, BotAccessResolution, BotAccessStat,
    BotAccessTargetDeps, BotFileToolAccess, RefusedReason, bot_access_private_roots, covered_by_bot_locations,
    location, resolve_bot_access_target,
};
use aiden_bots::file_tool_router::BotFileToolLocation;
use aiden_bots::plans::domain::ApprovedRoot;
use tempfile::TempDir;

fn temp_home(prefix: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = std::fs::canonicalize(dir.path()).unwrap();
    let _ = prefix;
    (dir, home)
}

fn roots_deps(home: PathBuf, private_roots: Vec<PathBuf>, roots: Arc<Mutex<Vec<ApprovedRoot>>>) -> BotAccessTargetDeps {
    BotAccessTargetDeps::new(
        move || home.clone(),
        move || private_roots.clone(),
        move || Ok(roots.lock().unwrap().clone()),
    )
}

/// ts: resolve folders, files, home, symlinks and exact approved-root boundaries
#[tokio::test]
async fn resolve_folders_files_home_symlinks_and_exact_approved_root_boundaries() {
    let (_temp, home) = temp_home("bot-target-");
    let documents = home.join("Documents");
    let taxes = documents.join("Taxes");
    let private_root = home.join("Aiden");
    std::fs::create_dir_all(&taxes).unwrap();
    std::fs::create_dir_all(private_root.join("bots").join("x")).unwrap();
    std::fs::write(taxes.join("2025.pdf"), "return").unwrap();
    symlink(private_root.join("bots").join("x"), home.join("link")).unwrap();
    let roots = Arc::new(Mutex::new(Vec::<ApprovedRoot>::new()));
    let deps = roots_deps(home.clone(), vec![private_root.clone()], Arc::clone(&roots));
    let file = resolve_bot_access_target(taxes.join("2025.pdf").to_str().unwrap(), &deps).await.unwrap();
    let BotAccessResolution::Folder { root, label, place, device, inode, always, .. } = file else {
        panic!("Expected folder");
    };
    assert_eq!(root, taxes);
    assert_eq!(label, "Taxes");
    assert_eq!(place, "~/Documents/Taxes");
    let metadata = std::fs::metadata(&taxes).unwrap();
    assert_eq!(device, metadata.dev().to_string());
    assert_eq!(inode, metadata.ino().to_string());
    assert_eq!(always, BotAccessAlways::New);
    assert_eq!(
        resolve_bot_access_target(home.join("link").to_str().unwrap(), &deps).await.unwrap(),
        BotAccessResolution::Refused { reason: RefusedReason::Private }
    );
    *roots.lock().unwrap() = vec![ApprovedRoot {
        id: "root_a".to_owned(),
        folder_path: documents.to_string_lossy().into_owned(),
        device: None,
        inode: None,
    }];
    let resolved = resolve_bot_access_target(taxes.to_str().unwrap(), &deps).await.unwrap();
    assert_eq!(
        match resolved {
            BotAccessResolution::Folder { always, .. } => always,
            _ => panic!(),
        },
        BotAccessAlways::None { reason: BotAccessAlwaysReason::Covered }
    );
    let resolved = resolve_bot_access_target(documents.to_str().unwrap(), &deps).await.unwrap();
    assert_eq!(
        match resolved {
            BotAccessResolution::Folder { always, .. } => always,
            _ => panic!(),
        },
        BotAccessAlways::Existing { root_id: "root_a".to_owned() }
    );
    *roots.lock().unwrap() = vec![ApprovedRoot {
        id: "root_a".to_owned(),
        folder_path: taxes.to_string_lossy().into_owned(),
        device: None,
        inode: None,
    }];
    let resolved = resolve_bot_access_target(documents.to_str().unwrap(), &deps).await.unwrap();
    assert_eq!(
        match resolved {
            BotAccessResolution::Folder { always, .. } => always,
            _ => panic!(),
        },
        BotAccessAlways::None { reason: BotAccessAlwaysReason::Overlaps }
    );
    let resolved = resolve_bot_access_target("~", &deps).await.unwrap();
    assert_eq!(
        match resolved {
            BotAccessResolution::Folder { always, .. } => always,
            _ => panic!(),
        },
        BotAccessAlways::None { reason: BotAccessAlwaysReason::Home }
    );
    let resolved = resolve_bot_access_target("~/Documents/Taxes", &deps).await.unwrap();
    assert_eq!(
        match resolved {
            BotAccessResolution::Folder { root, .. } => root,
            _ => panic!(),
        },
        taxes
    );
    for (input, reason) in [
        ("relative".to_owned(), RefusedReason::NotAbsolute),
        ("/".to_owned(), RefusedReason::FilesystemRoot),
        (home.join("missing").to_string_lossy().into_owned(), RefusedReason::NotFound),
        (format!("/{}", "é".repeat(2048)), RefusedReason::TooLong),
    ] {
        assert_eq!(
            resolve_bot_access_target(&input, &deps).await.unwrap(),
            BotAccessResolution::Refused { reason },
            "{input}"
        );
    }
    assert_eq!(resolve_bot_access_target("whole_mac", &deps).await.unwrap(), BotAccessResolution::WholeMac);
}

fn located(root: &str, access: Option<BotFileToolAccess>) -> BotFileToolLocation {
    let mut location = location(root);
    location.access = access;
    location
}

/// ts: coverage respects path segments and independently sufficient access mode
#[test]
fn coverage_respects_path_segments_and_independently_sufficient_access_mode() {
    assert!(covered_by_bot_locations(Path::new("/a/b/c"), &[located("/a/b", None)], BotFileToolAccess::Write));
    assert!(!covered_by_bot_locations(Path::new("/a/bc"), &[located("/a/b", None)], BotFileToolAccess::Write));
    assert!(!covered_by_bot_locations(
        Path::new("/a/b/c"),
        &[located("/a/b", Some(BotFileToolAccess::Read))],
        BotFileToolAccess::Write
    ));
    assert!(covered_by_bot_locations(
        Path::new("/a/b/c"),
        &[located("/a/b", Some(BotFileToolAccess::Read)), located("/a/b/c", Some(BotFileToolAccess::Write))],
        BotFileToolAccess::Write
    ));
}

/// ts: private storage and its parents are refused while Home remains once-only
#[tokio::test]
async fn private_storage_and_its_parents_are_refused_while_home_remains_once_only() {
    let (_temp, home) = temp_home("bot-target-private-");
    let parent = home.join("Library").join("Application Support");
    let private_root = parent.join("Aiden");
    let config_directory = home.join(".aiden");
    std::fs::create_dir_all(private_root.join("bots").join("other")).unwrap();
    std::fs::create_dir(&config_directory).unwrap();
    std::fs::write(config_directory.join("extra-config.json"), "config outside userData").unwrap();
    std::fs::create_dir(home.join("Documents")).unwrap();
    symlink(&parent, home.join("alias")).unwrap();
    symlink(&config_directory, home.join("config-alias")).unwrap();
    let roots = Arc::new(Mutex::new(Vec::new()));
    let private_roots = bot_access_private_roots(&private_root, &config_directory);
    let deps = roots_deps(home.clone(), private_roots, Arc::clone(&roots));
    for requested in [
        parent.clone(),
        home.join("Library"),
        home.join("alias"),
        private_root.clone(),
        config_directory.clone(),
        config_directory.join("extra-config.json"),
        home.join("config-alias"),
    ] {
        assert_eq!(
            resolve_bot_access_target(requested.to_str().unwrap(), &deps).await.unwrap(),
            BotAccessResolution::Refused { reason: RefusedReason::Private },
            "{}",
            requested.display()
        );
    }
    let ordinary = resolve_bot_access_target(home.join("Documents").to_str().unwrap(), &deps).await.unwrap();
    assert!(matches!(ordinary, BotAccessResolution::Folder { .. }));
    if let BotAccessResolution::Folder { always, .. } = ordinary {
        assert_eq!(always, BotAccessAlways::New);
    }
    let resolved = resolve_bot_access_target("~", &deps).await.unwrap();
    if let BotAccessResolution::Folder { always, .. } = resolved {
        assert_eq!(always, BotAccessAlways::None { reason: BotAccessAlwaysReason::Home });
    } else {
        panic!("expected folder");
    }
}

/// ts: only approved roots overlapping the target invalidate its inventory snapshot
#[tokio::test]
async fn only_approved_roots_overlapping_the_target_invalidate_its_inventory_snapshot() {
    let (_temp, home) = temp_home("bot-target-inventory-");
    let target = home.join("Documents").join("Taxes");
    let unrelated = home.join("Documents-old");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::create_dir(&unrelated).unwrap();
    let roots = Arc::new(Mutex::new(Vec::<ApprovedRoot>::new()));
    let deps = roots_deps(home.clone(), Vec::new(), Arc::clone(&roots));
    let revision = || {
        let deps = deps.clone();
        let target = target.clone();
        async move {
            let resolved = resolve_bot_access_target(target.to_str().unwrap(), &deps).await.unwrap();
            match resolved {
                BotAccessResolution::Folder { inventory_revision, .. } => inventory_revision,
                _ => panic!("expected folder"),
            }
        }
    };
    let captured = revision().await;
    assert!(captured.is_some());
    *roots.lock().unwrap() = vec![ApprovedRoot {
        id: "unrelated".to_owned(),
        folder_path: unrelated.to_string_lossy().into_owned(),
        device: None,
        inode: None,
    }];
    assert_eq!(revision().await, captured, "an unrelated addition leaves the answer valid");
    roots.lock().unwrap().clear();
    assert_eq!(revision().await, captured, "an unrelated removal leaves the answer valid");
    for folder in [target.parent().unwrap().to_path_buf(), target.clone(), target.join("2025")] {
        std::fs::create_dir_all(&folder).unwrap();
        *roots.lock().unwrap() = vec![ApprovedRoot {
            id: "relevant".to_owned(),
            folder_path: folder.to_string_lossy().into_owned(),
            device: None,
            inode: None,
        }];
        assert_ne!(revision().await, captured, "{}", folder.display());
    }
}

struct FailingFilesystem;

#[async_trait::async_trait]
impl BotAccessFilesystem for FailingFilesystem {
    async fn realpath(&self, _path: &Path) -> Result<PathBuf, std::io::Error> {
        Err(std::io::Error::other("temporary disk read failure"))
    }
    async fn stat(&self, _path: &Path) -> Result<BotAccessStat, std::io::Error> {
        Err(std::io::Error::other("unreachable"))
    }
}

/// ts: a transient target filesystem read failure is preserved rather than declared stale or missing
#[tokio::test]
async fn a_transient_target_filesystem_read_failure_is_preserved_rather_than_declared_stale_or_missing() {
    let deps = BotAccessTargetDeps::new(|| PathBuf::from("/home"), Vec::new, || Ok(Vec::new()))
        .with_filesystem(Arc::new(FailingFilesystem));
    let error = resolve_bot_access_target("/ordinary", &deps).await.unwrap_err();
    assert!(error.message().contains("temporary disk read failure"), "{}", error.message());
    assert!(!error.is_stale());
}
