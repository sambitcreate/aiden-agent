//! port-of: main/services/aiden-remote-approved-roots.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "the parity harness fails loudly")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_remote_crypto::{CryptoError, OsRandom, RandomSource};
use aiden_remote_host::approved_roots::{AddFolderOptions, ApprovedRootService};
use aiden_remote_host::browser::{ApprovedRootsPort, BrowserOptions, RemoteWorkspaceBrowserService};
use aiden_remote_host::handles::{
    ApprovedRootView, FileStat, HandleFilesystem, HandleStore, ManualClock, SystemFilesystem,
    verify_approved_root_identity,
};
use aiden_remote_host::ports::WorkspaceBrowserPort;
use aiden_remote_host::state::{ApprovedRoot, StateRegistry};
use aiden_remote_host::{HostError, HostResult};

use crate::support::{Fixture, default_doc};

static NEXT: AtomicUsize = AtomicUsize::new(1);

fn fixture_directory() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "aiden-approved-root-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::canonicalize(&path).unwrap()
}

/// `AidenRemoteWorkspaceBrowserService`'s approved roots, refreshed from the live registry (the
/// production adapter blocks on the host runtime; the test projects the same `approvedRoots[]`).
struct TestRoots {
    roots: Mutex<Vec<ApprovedRootView>>,
    registry: Arc<StateRegistry>,
    approval_store: PathBuf,
    runtime: tokio::runtime::Handle,
}

impl TestRoots {
    fn refresh(&self) {
        let handle = self.runtime.clone();
        let registry = Arc::clone(&self.registry);
        let document = tokio::task::block_in_place(|| handle.block_on(registry.snapshot())).unwrap();
        *self.roots.lock().unwrap() =
            document.approved_roots.iter().filter_map(ApprovedRootView::from_object).collect();
    }
}

impl ApprovedRootsPort for TestRoots {
    fn approved_roots(&self) -> HostResult<Vec<ApprovedRootView>> {
        Ok(self.roots.lock().unwrap().clone())
    }

    fn approval_store(&self) -> PathBuf {
        self.approval_store.clone()
    }
}

struct App {
    directory: PathBuf,
    state: Arc<StateRegistry>,
    service: ApprovedRootService,
}

async fn fixture() -> App {
    let directory = fixture_directory();
    let fixture = Fixture::from_parts(
        {
            let storage = Arc::new(crate::support::MemStorage::default());
            *storage.stored.lock().unwrap() = default_doc(1, None);
            storage
        },
        Arc::new(crate::support::TestDeps::new(12_345, None)),
        true,
    );
    let directory_for_service = directory.clone();
    let registry = Arc::clone(&fixture.registry);
    let store: Arc<dyn aiden_remote_host::approved_roots::ApprovedRootStore> = registry;
    let service = ApprovedRootService::new(
        store,
        Arc::new(SystemFilesystem),
        Arc::new(|| 12_345),
        Arc::new(FixedRandom),
        Arc::new(move || directory_for_service.to_string_lossy().into_owned()),
    );
    App { directory, state: fixture.registry, service }
}

/// `randomBytes: (size) => Buffer.alloc(size, 3)`.
struct FixedRandom;
impl RandomSource for FixedRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        buf.fill(3);
        Ok(())
    }
}

fn browser_for(app: &App, runtime: tokio::runtime::Handle) -> (RemoteWorkspaceBrowserService, Arc<TestRoots>) {
    let roots = Arc::new(TestRoots {
        roots: Mutex::new(Vec::new()),
        registry: Arc::clone(&app.state),
        approval_store: app.directory.clone(),
        runtime,
    });
    let browser = RemoteWorkspaceBrowserService::new(BrowserOptions {
        instance_id: "test-instance".to_owned(),
        roots: roots.clone(),
        handles: Arc::new(HandleStore::with_options(
            10_000,
            5_000,
            ManualClock::new(12_345).function(),
            Arc::new(OsRandom),
        )),
        filesystem: Arc::new(SystemFilesystem),
        now: Arc::new(|| 12_345),
    });
    (browser, roots)
}

fn root_ids(value: &Value) -> Vec<String> {
    value
        .get("roots")
        .and_then(Value::as_array)
        .map(|roots| {
            roots.iter().filter_map(|root| root.get("id").and_then(Value::as_str).map(str::to_owned)).collect()
        })
        .unwrap_or_default()
}

fn roots_json(value: &Value) -> String {
    aiden_json::to_string(&value.get("roots").cloned().unwrap_or(Value::Null))
}

fn stored_roots(app: &App) -> Vec<ApprovedRoot> {
    let document = futures_block(app.state.snapshot()).unwrap();
    document.approved_roots.iter().filter_map(ApprovedRoot::from_object).collect()
}

fn futures_block<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(future))
}

/// ts: Bot-only approvals remain in inventory but invisible to browsing until an ordinary phone approval
#[tokio::test(flavor = "multi_thread")]
async fn bot_only_approvals_remain_in_inventory_but_invisible_to_browsing_until_an_ordinary_phone_approval() {
    let app = fixture().await;
    let folder = app.directory.join("Taxes");
    std::fs::create_dir(&folder).unwrap();
    let folder_text = folder.to_string_lossy().into_owned();
    let root = app
        .service
        .add_local_folder(
            &folder_text,
            AddFolderOptions {
                bots_only: true,
                operation_id: Some("bot-attempt".to_owned()),
                ..AddFolderOptions::default()
            },
        )
        .await
        .unwrap();
    let (browser, roots) = browser_for(&app, tokio::runtime::Handle::current());
    assert!(stored_roots(&app)[0].bots_only);
    roots.refresh();
    assert_eq!(root_ids(&browser.list_roots("phone").unwrap()), Vec::<String>::new());
    assert_eq!(
        app.service
            .add_local_folder(
                &folder_text,
                AddFolderOptions { bots_only: true, operation_id: None, ..AddFolderOptions::default() },
            )
            .await
            .unwrap()
            .id,
        root.id
    );
    let ordinary = app.service.add_local_folder(&folder_text, AddFolderOptions::default()).await.unwrap();
    assert_eq!(ordinary.id, root.id);
    assert!(!ordinary.bots_only);
    assert_eq!(ordinary.bot_grant_operation_id, None);
    roots.refresh();
    assert_eq!(root_ids(&browser.list_roots("phone").unwrap()), vec![root.id.clone()]);
    assert!(
        !app.service.remove_local_root(&root.id, Some("bot-attempt")).await.unwrap(),
        "compensation never removes a root shared with phones"
    );
    std::fs::remove_dir_all(&app.directory).unwrap();
}

/// ts: approved roots canonicalize symlinks and persist filesystem identity without exposing it remotely
#[tokio::test(flavor = "multi_thread")]
async fn approved_roots_canonicalize_symlinks_and_persist_filesystem_identity_without_exposing_it_remotely() {
    let app = fixture().await;
    let folder = app.directory.join("Workspace");
    let alias = app.directory.join("Alias");
    std::fs::create_dir(&folder).unwrap();
    std::os::unix::fs::symlink(&folder, &alias).unwrap();
    let root = app.service.add_local_folder(&alias.to_string_lossy(), AddFolderOptions::default()).await.unwrap();
    assert_eq!(root.folder_path, std::fs::canonicalize(&folder).unwrap().to_string_lossy());
    assert_eq!(root.label, "Workspace");
    assert!(root.device.chars().all(|c| c.is_ascii_digit()), "{}", root.device);
    assert!(root.inode.chars().all(|c| c.is_ascii_digit()), "{}", root.inode);
    assert_eq!(root.policy_revision, "remote-browser-v1:no-hidden-system");
    std::fs::remove_dir_all(&app.directory).unwrap();
}

/// ts: ordinary phone roots coexist with hidden overlapping Bot roots without exposing hidden approvals
#[tokio::test(flavor = "multi_thread")]
async fn ordinary_phone_roots_coexist_with_hidden_overlapping_bot_roots_without_exposing_hidden_approvals() {
    for relation in ["parent", "child"] {
        let app = fixture().await;
        let taxes = app.directory.join("Documents").join("Taxes");
        let year = taxes.join("2025");
        std::fs::create_dir_all(&year).unwrap();
        let hidden = app
            .service
            .add_local_folder(
                &taxes.to_string_lossy(),
                AddFolderOptions {
                    bots_only: true,
                    operation_id: Some("bot-grant".to_owned()),
                    ..AddFolderOptions::default()
                },
            )
            .await
            .unwrap();
        let visible_path = if relation == "parent" { taxes.parent().unwrap().to_path_buf() } else { year.clone() };
        let visible = app
            .service
            .add_local_folder(
                &visible_path.to_string_lossy(),
                AddFolderOptions { root_id: Some(format!("root_phone_{relation}")), ..AddFolderOptions::default() },
            )
            .await
            .unwrap();
        assert_ne!(visible.id, hidden.id);
        let inventory = stored_roots(&app);
        assert_eq!(inventory.len(), 2);
        assert_eq!(inventory.iter().find(|root| root.id == hidden.id), Some(&hidden));
        let (browser, roots) = browser_for(&app, tokio::runtime::Handle::current());
        roots.refresh();
        let listed = browser.list_roots("phone").unwrap();
        assert_eq!(root_ids(&listed), vec![visible.id.clone()]);
        assert!(!roots_json(&listed).contains(&hidden.id));
        assert!(!roots_json(&listed).contains("bot-grant"));
        let nested = visible_path.join("nested");
        std::fs::create_dir(&nested).unwrap();
        let rejected =
            app.service.add_local_folder(&nested.to_string_lossy(), AddFolderOptions::default()).await.unwrap_err();
        assert!(rejected.to_string().contains("already covered"), "{rejected}");
        assert!(!app.service.remove_local_root(&visible.id, Some("bot-grant")).await.unwrap());
        assert!(app.service.remove_local_root(&hidden.id, Some("bot-grant")).await.unwrap());
        roots.refresh();
        assert_eq!(root_ids(&browser.list_roots("phone").unwrap()), vec![visible.id]);
        std::fs::remove_dir_all(&app.directory).unwrap();
    }
}

/// ts: approved roots reuse exact folders and reject nested overlap, files, and filesystem root
#[tokio::test(flavor = "multi_thread")]
async fn approved_roots_reuse_exact_folders_and_reject_nested_overlap_files_and_filesystem_root() {
    let app = fixture().await;
    let parent = app.directory.join("parent");
    let child = parent.join("child");
    let file = app.directory.join("file.txt");
    std::fs::create_dir_all(&child).unwrap();
    std::fs::write(&file, "x").unwrap();
    let root = app.service.add_local_folder(&parent.to_string_lossy(), AddFolderOptions::default()).await.unwrap();
    assert_eq!(
        app.service.add_local_folder(&parent.to_string_lossy(), AddFolderOptions::default()).await.unwrap().id,
        root.id
    );
    let rejected =
        app.service.add_local_folder(&child.to_string_lossy(), AddFolderOptions::default()).await.unwrap_err();
    assert!(rejected.to_string().contains("already covered"), "{rejected}");
    let rejected =
        app.service.add_local_folder(&file.to_string_lossy(), AddFolderOptions::default()).await.unwrap_err();
    assert!(rejected.to_string().contains("must be a directory"), "{rejected}");
    let root_of_disk = if cfg!(windows) { "C:\\" } else { "/" };
    let rejected = app.service.add_local_folder(root_of_disk, AddFolderOptions::default()).await.unwrap_err();
    assert!(rejected.to_string().contains("filesystem root"), "{rejected}");
    std::fs::remove_dir_all(&app.directory).unwrap();
}

/// ts: approving an entire home folder requires a separate local confirmation
#[tokio::test(flavor = "multi_thread")]
async fn approving_an_entire_home_folder_requires_a_separate_local_confirmation() {
    let app = fixture().await;
    let rejected =
        app.service.add_local_folder(&app.directory.to_string_lossy(), AddFolderOptions::default()).await.unwrap_err();
    assert!(rejected.to_string().contains("requires local confirmation"), "{rejected}");
    let root = app
        .service
        .add_local_folder(
            &app.directory.to_string_lossy(),
            AddFolderOptions { confirm_home_directory: true, ..AddFolderOptions::default() },
        )
        .await
        .unwrap();
    assert_eq!(root.folder_path, std::fs::canonicalize(&app.directory).unwrap().to_string_lossy());
    assert!(app.service.remove_local_root(&root.id, None).await.unwrap());
    std::fs::remove_dir_all(&app.directory).unwrap();
}

fn stored_root(directory: &Path) -> (String, String, String, u64) {
    let folder_path = std::fs::canonicalize(directory).unwrap().to_string_lossy().into_owned();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let live = std::fs::metadata(&folder_path).unwrap();
        (folder_path, live.dev().to_string(), live.ino().to_string(), live.dev())
    }
    #[cfg(not(unix))]
    {
        (folder_path, "0".to_owned(), "0".to_owned(), 0)
    }
}

fn root_view(folder_path: &str, device: &str, inode: &str) -> ApprovedRootView {
    ApprovedRootView {
        id: "root-1".to_owned(),
        label: "Root".to_owned(),
        folder_path: folder_path.to_owned(),
        device: device.to_owned(),
        inode: inode.to_owned(),
        policy_revision: "remote-browser-v1:no-hidden-system".to_owned(),
        created_at: 1,
        bots_only: false,
    }
}

/// ts: an approved root on the approval-store volume survives a remount that renumbers it
#[test]
fn an_approved_root_on_the_approval_store_volume_survives_a_remount_that_renumbers_it() {
    let directory = fixture_directory();
    let (folder_path, _device, inode, live_device) = stored_root(&directory);
    // macOS assigns APFS st_dev at mount time, so a reboot changes it while the folder, its path
    // and its inode stay the same.
    let remounted = (live_device + 3).to_string();
    let approval_store = std::env::temp_dir();
    assert_eq!(
        verify_approved_root_identity(
            &SystemFilesystem,
            &root_view(&folder_path, &remounted, &inode),
            &approval_store.to_string_lossy()
        ),
        Some(aiden_remote_host::handles::ApprovedRootIdentity {
            root: folder_path.clone(),
            device: live_device.to_string(),
            inode: inode.clone(),
        })
    );
    std::fs::remove_dir_all(&directory).unwrap();
}

/// A filesystem whose `stat(approvalStore)` reports another volume (an external drive or a disk
/// image that presents the same path and inode).
struct OtherVolumeFilesystem {
    approval_store: PathBuf,
    live_device: u64,
}

impl HandleFilesystem for OtherVolumeFilesystem {
    fn realpath(&self, path: &Path) -> Result<PathBuf, String> {
        SystemFilesystem.realpath(path)
    }

    fn stat(&self, path: &Path) -> Result<FileStat, String> {
        if path == self.approval_store {
            let live = SystemFilesystem.stat(path)?;
            return Ok(FileStat { device: self.live_device + 1, ..live });
        }
        SystemFilesystem.stat(path)
    }
}

/// ts: an approved root fails closed when its folder, path, or volume is replaced
#[test]
fn an_approved_root_fails_closed_when_its_folder_path_or_volume_is_replaced() {
    let directory = fixture_directory();
    let (folder_path, device, inode, live_device) = stored_root(&directory);
    let approval_store = std::env::temp_dir();
    let approval_store_text = approval_store.to_string_lossy().into_owned();
    let renumbered = (live_device + 3).to_string();
    let bumped_inode = (inode.parse::<u64>().unwrap() + 1).to_string();
    assert_eq!(
        verify_approved_root_identity(
            &SystemFilesystem,
            &root_view(&folder_path, &renumbered, &bumped_inode),
            &approval_store_text
        ),
        None
    );

    let alias = PathBuf::from(format!("{}-alias", directory.to_string_lossy()));
    std::os::unix::fs::symlink(&folder_path, &alias).unwrap();
    assert_eq!(
        verify_approved_root_identity(
            &SystemFilesystem,
            &root_view(&alias.to_string_lossy(), &device, &inode),
            &approval_store_text
        ),
        None
    );
    std::fs::remove_file(&alias).unwrap();

    // A folder on another volume (an external drive, a disk image) keeps the exact device check:
    // a replacement volume can present the same path and inode without touching the approval
    // records.
    let other_volume = OtherVolumeFilesystem { approval_store, live_device };
    assert_eq!(
        verify_approved_root_identity(
            &other_volume,
            &root_view(&folder_path, &renumbered, &inode),
            &approval_store_text
        ),
        None
    );
    assert!(
        verify_approved_root_identity(&other_volume, &root_view(&folder_path, &device, &inode), &approval_store_text)
            .is_some()
    );

    std::fs::remove_dir_all(&directory).unwrap();
    assert_eq!(
        verify_approved_root_identity(
            &SystemFilesystem,
            &root_view(&folder_path, &device, &inode),
            &approval_store_text
        ),
        None
    );
}

// A HostError must carry the messages the TS tests match (`/already covered/u`, …).
#[allow(dead_code, reason = "keeps the parity error type in scope for the fixtures above")]
fn _host_error_is_the_plain_message(error: HostError) -> String {
    error.to_string()
}
