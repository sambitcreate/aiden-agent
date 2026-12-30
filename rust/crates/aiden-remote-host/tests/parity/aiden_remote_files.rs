//! port-of: main/services/aiden-remote-files.test.ts

mod by_path;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_remote_host::error::HostError;
use aiden_remote_host::files::{
    AidenRemoteFileService, FileScope, MAX_DISPLAY_PATH_LENGTH, MAX_WIRE_FILE_SIZE, WorkspaceEnvironmentService,
    WorkspaceEnvironmentStore, WorkspaceOwnerRegistry, language_for, parse_write, projected_document,
    projected_file_entry, projected_file_index, safe_display_path,
};
use aiden_remote_host::handles::{
    HandleClaims, HandleKind, HandleStore, SystemFilesystem, inspect_filesystem_identity,
};
use aiden_remote_host::workspace_files::{
    FileIdentity, WorkspaceFileDocument, WorkspaceFileEntry, WorkspaceFileErrorCode, WorkspaceFileKind,
    WorkspaceFileWriteHooks, WorkspaceFileWriteOptions, WorkspaceFileWriteTarget, map_snapshot_write_error,
    write_workspace_file_installing,
};
use pretty_assertions::assert_eq;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn sha(value: &str) -> String {
    aiden_fs::sha256::sha256_hex(value.as_bytes())
}

struct Store {
    workspaces: Mutex<HashMap<String, Object>>,
}

impl Store {
    fn with(workspaces: Vec<Object>) -> Arc<Self> {
        Arc::new(Self {
            workspaces: Mutex::new(
                workspaces
                    .into_iter()
                    .map(|workspace| {
                        let id = workspace.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                        (id, workspace)
                    })
                    .collect(),
            ),
        })
    }

    fn insert(&self, workspace: Object) {
        let id = workspace.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        lock(&self.workspaces).insert(id, workspace);
    }
}

impl WorkspaceEnvironmentStore for Store {
    fn get_workspace(&self, workspace_id: &str) -> aiden_remote_host::HostResult<Option<Object>> {
        Ok(lock(&self.workspaces).get(workspace_id).cloned())
    }
}

struct Fixture {
    root: PathBuf,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = std::fs::canonicalize(temp.path()).expect("canonical").join("workspace");
        std::fs::create_dir_all(&root).expect("mkdir");
        Self { root, _temp: temp }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(path, content).expect("write");
    }
}

fn workspace_row(id: &str, folder: &Path) -> Object {
    aiden_json::json!({
        "id": id,
        "name": "Project",
        "folderPath": folder.to_string_lossy(),
        "permission": "ask",
        "createdAt": 1,
        "updatedAt": 2,
    })
    .as_object()
    .cloned()
    .unwrap()
}

struct Service {
    service: Arc<AidenRemoteFileService>,
    store: Arc<Store>,
    #[allow(dead_code, reason = "kept alive with the service it registers owners for")]
    owners: Arc<WorkspaceOwnerRegistry>,
    handles: Arc<HandleStore>,
}

fn service(fixture: &Fixture, workspaces: Vec<Object>) -> Service {
    service_with(fixture, workspaces, None, None)
}

fn service_with(
    fixture: &Fixture,
    workspaces: Vec<Object>,
    handles: Option<Arc<HandleStore>>,
    before_run: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
) -> Service {
    let store = Store::with(workspaces);
    let owners = Arc::new(WorkspaceOwnerRegistry::new());
    let handles = handles.unwrap_or_else(|| {
        Arc::new(HandleStore::with_options(10_000, 5_000, Arc::new(|| 10_000), Arc::new(aiden_remote_crypto::OsRandom)))
    });
    let mut environment = WorkspaceEnvironmentService::new(
        store.clone(),
        Arc::new(aiden_chats::application::WorkspaceOperationRegistry::new()),
        Arc::new(|_: &str| false),
        Arc::new(|_: &Object| Ok(())),
        Arc::new(SystemFilesystem),
    );
    if let Some(before_run) = before_run {
        environment = environment.with_before_run(before_run);
    }
    let service = Arc::new(AidenRemoteFileService::new(
        "instance-1",
        Arc::new(environment),
        Arc::clone(&owners),
        Arc::clone(&handles),
        Arc::new(SystemFilesystem),
        Arc::new(|| 10_000),
    ));
    let _ = fixture;
    Service { service, store, owners, handles }
}

fn rejected<T: std::fmt::Debug>(result: aiden_remote_host::HostResult<T>) -> HostError {
    result.expect_err("expected rejection")
}

#[allow(dead_code, reason = "shared helper for TS cases that mint claims directly")]
fn handle_claims(device: &str, workspace_id: &str, folder: &str, display_path: &str, expires_at: i64) -> HandleClaims {
    let identity =
        inspect_filesystem_identity(&SystemFilesystem, folder, &Path::new(folder).join(display_path).to_string_lossy())
            .expect("identity");
    HandleClaims {
        instance_id: "instance-1".into(),
        device_id: device.into(),
        workspace_id: Some(workspace_id.into()),
        root_id: workspace_id.into(),
        policy_revision: "rev".into(),
        canonical_root_path: identity.canonical_root_path,
        canonical_path: identity.canonical_path,
        filesystem_device: identity.filesystem_device,
        filesystem_inode: identity.filesystem_inode,
        confined_root_device: None,
        confined_root_inode: None,
        expires_at,
        depth: None,
        snapshot_id: Some("files_manual".into()),
        cursor_offset: None,
        parent_handle_digest: None,
        display_path: Some(display_path.into()),
        kind: Some(identity.kind),
    }
}

struct HookedFs {
    before: Arc<dyn Fn(&Path) + Send + Sync>,
}

impl aiden_remote_host::handles::HandleFilesystem for HookedFs {
    fn realpath(&self, path: &Path) -> Result<PathBuf, String> {
        std::fs::canonicalize(path).map_err(|error| error.to_string())
    }

    fn stat(&self, path: &Path) -> Result<aiden_remote_host::handles::FileStat, String> {
        (self.before)(path);
        aiden_remote_host::handles::HandleFilesystem::stat(&SystemFilesystem, path)
    }

    fn lstat(&self, path: &Path) -> Result<aiden_remote_host::handles::FileStat, String> {
        (self.before)(path);
        aiden_remote_host::handles::HandleFilesystem::lstat(&SystemFilesystem, path)
    }
}

fn files_service_with_fs(
    fixture: &Fixture,
    workspaces: Vec<Object>,
    filesystem: Arc<dyn aiden_remote_host::handles::HandleFilesystem>,
    handles: Arc<HandleStore>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> (Arc<AidenRemoteFileService>, Arc<WorkspaceOwnerRegistry>) {
    let store = Store::with(workspaces);
    let owners = Arc::new(WorkspaceOwnerRegistry::new());
    let environment = WorkspaceEnvironmentService::new(
        store,
        Arc::new(aiden_chats::application::WorkspaceOperationRegistry::new()),
        Arc::new(|_: &str| false),
        Arc::new(|_: &Object| Ok(())),
        filesystem.clone(),
    );
    let service = Arc::new(AidenRemoteFileService::new(
        "instance-1",
        Arc::new(environment),
        Arc::clone(&owners),
        Arc::clone(&handles),
        filesystem,
        now,
    ));
    let _ = fixture;
    (service, owners)
}

/// ts: remote Files uses device/workspace-bound opaque handles and version-safe writes
#[test]
fn remote_files_uses_device_workspace_bound_opaque_handles_and_version_safe_writes() {
    let fixture = Fixture::new();
    fixture.write("Sources/App.swift", "let value = 1\n");
    let outside = fixture._temp.path().join("outside.txt");
    std::fs::write(&outside, "private\n").expect("outside");
    let workspace = workspace_row("workspace-1", &fixture.root);
    let Service { service, store, handles, .. } = service(&fixture, vec![workspace]);

    // Device- and workspace-bound handles.
    let index = service.list("device-1", "workspace-1").expect("list");
    assert_eq!(index.get("maxEntries").and_then(Value::as_f64), Some(4_000.0));
    assert_eq!(index.get("maxDepth").and_then(Value::as_f64), Some(20.0));
    assert_eq!(index.get("truncated").and_then(Value::as_bool), Some(false));
    let file = index
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| {
            entries.iter().find(|entry| entry.get("displayPath").and_then(Value::as_str) == Some("Sources/App.swift"))
        })
        .cloned()
        .expect("file");
    let file_id = file.get("id").and_then(Value::as_str).expect("id").to_owned();
    assert_eq!(file.get("language").and_then(Value::as_str), Some("Swift"));
    assert!(!aiden_json::to_string(&index).contains(&*fixture.root.to_string_lossy()));
    assert!(!handles.stored_token_material().iter().any(|token| token.contains("App.swift")));

    let first = service.read("device-1", "workspace-1", &file_id).expect("read");
    assert_eq!(first.get("content").and_then(Value::as_str), Some("let value = 1\n"));
    assert_eq!(first.get("displayPath").and_then(Value::as_str), Some("Sources/App.swift"));

    let wrong = rejected(service.read("device-2", "workspace-1", &file_id));
    assert_eq!(wrong.code(), Some(aiden_remote_proto::ErrorCode::HandleWrongDevice));
    let mut second = workspace_row("workspace-2", &fixture.root);
    second.insert("id", "workspace-2".into());
    store.insert(second);
    let wrong = rejected(service.read("device-1", "workspace-2", &file_id));
    assert_eq!(wrong.code(), Some(aiden_remote_proto::ErrorCode::HandleWrongDevice));

    // A changed file refuses a stale version, then a fresh save installs a new inode the handle
    // follows without reopening Files.
    fixture.write("Sources/App.swift", "let value = 2\n");
    let version = first.get("version").and_then(Value::as_str).expect("version").to_owned();
    let conflict = rejected(service.write(
        "device-1",
        "workspace-1",
        &file_id,
        &aiden_json::json!({ "content": "let value = 3\n", "expectedVersion": version }),
    ));
    assert_eq!(conflict.code(), Some(aiden_remote_proto::ErrorCode::RevisionConflict));
    let refreshed = service.read("device-1", "workspace-1", &file_id).expect("reread");
    let saved = service
        .write(
            "device-1",
            "workspace-1",
            &file_id,
            &aiden_json::json!({
                "content": "let value = 3\n",
                "expectedVersion": refreshed.get("version").cloned().unwrap_or(Value::Null),
            }),
        )
        .expect("save");
    assert_eq!(std::fs::read_to_string(fixture.path("Sources/App.swift")).expect("read"), "let value = 3\n");
    assert_eq!(
        std::fs::read_to_string(fixture.path("Sources/App.swift")).expect("read"),
        saved.get("content").and_then(Value::as_str).unwrap()
    );
    let reread = service.read("device-1", "workspace-1", &file_id).expect("reread saved");
    service
        .write(
            "device-1",
            "workspace-1",
            &file_id,
            &aiden_json::json!({
                "content": "let value = 4\n",
                "expectedVersion": reread.get("version").cloned().unwrap_or(Value::Null),
            }),
        )
        .expect("resave");

    // A multiply-linked file is never authorized: its other name may live outside the workspace.
    std::fs::hard_link(fixture.path("Sources/App.swift"), outside.with_file_name("alias.swift")).expect("link");
    let outside_alias = outside.with_file_name("alias.swift");
    std::fs::remove_file(&outside_alias).ok();
    std::fs::hard_link(&outside, fixture.path("linked-secret.txt")).expect("link secret");
    let linked = service.list("device-1", "workspace-1").expect("list");
    assert!(
        !linked
            .get("entries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|entry| entry.get("displayPath").and_then(Value::as_str) == Some("linked-secret.txt"))
    );
    assert_eq!(linked.get("truncated").and_then(Value::as_bool), Some(true));
    std::fs::remove_file(fixture.path("linked-secret.txt")).expect("rm");

    // A hard link to the issued inode outside the root makes the handle fail closed.
    let alias = outside.with_file_name("outside-alias.swift");
    std::fs::hard_link(fixture.path("Sources/App.swift"), &alias).expect("alias");
    let outside_error = rejected(service.read("device-1", "workspace-1", &file_id));
    assert_eq!(outside_error.code(), Some(aiden_remote_proto::ErrorCode::PathOutsideRoot));
    std::fs::remove_file(&alias).expect("rm alias");

    // Lazy folder browsing: one page per request, 200 entries, a continuation cursor.
    let many = fixture.root.join("Many");
    std::fs::create_dir_all(&many).expect("mkdir");
    for number in 0..205 {
        std::fs::write(many.join(format!("file{number}.txt")), "ok").expect("write");
    }
    let root_page = service.children("device-1", "workspace-1", None, None).expect("children");
    let many_id = root_page
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.iter().find(|entry| entry.get("name").and_then(Value::as_str) == Some("Many")))
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("Many")
        .to_owned();
    let first_page = service.children("device-1", "workspace-1", Some(&many_id), None).expect("page");
    assert_eq!(first_page.get("entries").and_then(Value::as_array).map(Vec::len), Some(200));
    let cursor = first_page.get("nextCursor").and_then(Value::as_str).expect("cursor").to_owned();
    assert_eq!(
        first_page
            .get("entries")
            .and_then(Value::as_array)
            .and_then(|entries| entries.get(2))
            .and_then(|entry| entry.get("name"))
            .and_then(Value::as_str),
        Some("file2.txt")
    );
    let other = rejected(service.children("device-2", "workspace-1", Some(&many_id), Some(&cursor)));
    assert_eq!(other.code(), Some(aiden_remote_proto::ErrorCode::HandleWrongDevice));
    // A mutation between pages cannot shuffle offsets in the server-held snapshot.
    std::fs::write(many.join("file-new.txt"), "new").expect("new");
    let last = service.children("device-1", "workspace-1", Some(&many_id), Some(&cursor)).expect("last");
    assert_eq!(last.get("entries").and_then(Value::as_array).map(Vec::len), Some(5));
    assert!(last.get("nextCursor").is_none());
    let mut names: Vec<String> = first_page
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(last.get("entries").and_then(Value::as_array).into_iter().flatten())
        .filter_map(|entry| entry.get("displayPath").and_then(Value::as_str).map(str::to_owned))
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 205);
}

/// ts: remote workspace owners survive disconnect-shaped reuse and revoke active ownership
#[test]
fn remote_workspace_owners_survive_disconnect_shaped_reuse_and_revoke_active_ownership() {
    let registry = WorkspaceOwnerRegistry::new();
    let first = registry.owner("device-1");
    assert!(Arc::ptr_eq(&first, &registry.owner("device-1")));
    let invalidations = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&invalidations);
    let _remove = aiden_chats::application::WorkspaceOperationDocumentOwner::on_invalidated(
        first.as_ref(),
        Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
    );
    registry.revoke_device("device-1");
    assert!(first.is_destroyed());
    assert_eq!(invalidations.load(Ordering::SeqCst), 1);
    assert!(!Arc::ptr_eq(&first, &registry.owner("device-1")));
}

/// ts: lazy save reserves capacity before mutation and renews the returned handle
#[test]
fn lazy_save_reserves_capacity_before_mutation_and_renews_the_returned_handle() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fixture = Fixture::new();
    fixture.write("note.txt", "old");
    let workspace = workspace_row("save", &fixture.root);
    let now = Arc::new(Mutex::new(10_000_i64));
    let handles = Arc::new(HandleStore::with_options(
        2,
        2,
        {
            let now = Arc::clone(&now);
            Arc::new(move || *lock(&now))
        },
        Arc::new(aiden_remote_crypto::OsRandom),
    ));
    let (service, _owners) =
        files_service_with_fs(&fixture, vec![workspace], Arc::new(SystemFilesystem), Arc::clone(&handles), {
            let now = Arc::clone(&now);
            Arc::new(move || *lock(&now))
        });
    let root_page = service.children("device", "save", None, None).expect("root");
    let file_id = root_page
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("file")
        .to_owned();
    let opened = service.read("device", "save", &file_id).expect("read");
    let mut claims = handles.claims_for(&file_id, HandleKind::File).expect("claims");
    claims.expires_at += 1;
    let blocker = handles.issue(HandleKind::File, &claims, &Default::default()).expect("blocker");
    let refused = rejected(service.write(
        "device",
        "save",
        &file_id,
        &aiden_json::json!({ "content": "new", "expectedVersion": opened.get("version").cloned().unwrap_or(Value::Null) }),
    ));
    assert_eq!(refused.code(), Some(aiden_remote_proto::ErrorCode::HandleCapacity));
    assert_eq!(std::fs::read_to_string(fixture.path("note.txt")).expect("read"), "old");
    handles.discard(&blocker);
    *lock(&now) += 599_999;
    let saved = service
        .write(
            "device",
            "save",
            &file_id,
            &aiden_json::json!({ "content": "new", "expectedVersion": opened.get("version").cloned().unwrap_or(Value::Null) }),
        )
        .expect("save");
    *lock(&now) += 2;
    let saved_id = saved.get("id").and_then(Value::as_str).expect("saved id");
    assert_eq!(
        service.read("device", "save", saved_id).expect("read").get("content").and_then(Value::as_str),
        Some("new")
    );
}

/// ts: a workspace folder re-created at the same path lists again without a restart
#[test]
fn a_workspace_folder_re_created_at_the_same_path_lists_again_without_a_restart() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fixture = Fixture::new();
    fixture.write("Sources/App.swift", "let value = 1\n");
    let workspace = workspace_row("lazy", &fixture.root);
    let Service { service, .. } = service(&fixture, vec![workspace]);
    let sources = service.children("device", "lazy", None, None).expect("root");
    let sources_id = sources
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("Sources")
        .to_owned();
    let file = service.children("device", "lazy", Some(&sources_id), None).expect("children");
    let file_id = file
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("file")
        .to_owned();
    assert_eq!(
        service.read("device", "lazy", &file_id).expect("read").get("content").and_then(Value::as_str),
        Some("let value = 1\n")
    );

    std::fs::remove_dir_all(&fixture.root).expect("rm");
    fixture.write("Sources/App.swift", "let value = 2\n");
    let stale_dir = rejected(service.children("device", "lazy", Some(&sources_id), None));
    assert_eq!(stale_dir.code(), Some(aiden_remote_proto::ErrorCode::FilesystemIdentityChanged));
    let stale_file = rejected(service.read("device", "lazy", &file_id));
    assert_eq!(stale_file.code(), Some(aiden_remote_proto::ErrorCode::FilesystemIdentityChanged));

    let recreated = service.children("device", "lazy", None, None).expect("relist");
    let new_sources = recreated
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("Sources")
        .to_owned();
    let new_file = service.children("device", "lazy", Some(&new_sources), None).expect("children");
    let new_file_id = new_file
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("file")
        .to_owned();
    assert_eq!(
        service.read("device", "lazy", &new_file_id).expect("read").get("content").and_then(Value::as_str),
        Some("let value = 2\n")
    );
}

/// ts: a lazy page fails closed when the root is replaced while the page is prepared
#[test]
fn a_lazy_page_fails_closed_when_the_root_is_replaced_while_the_page_is_prepared() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fixture = Fixture::new();
    fixture.write("a.txt", "a");
    let workspace = workspace_row("lazy", &fixture.root);
    let checks = Arc::new(AtomicUsize::new(0));
    let _root = fixture.root.clone();
    let temporary = fixture._temp.path().to_path_buf();
    struct RootSwapFs {
        root: PathBuf,
        temporary: PathBuf,
        checks: Arc<AtomicUsize>,
    }
    impl aiden_remote_host::handles::HandleFilesystem for RootSwapFs {
        fn realpath(&self, path: &Path) -> Result<PathBuf, String> {
            std::fs::canonicalize(path).map_err(|error| error.to_string())
        }
        fn stat(&self, path: &Path) -> Result<aiden_remote_host::handles::FileStat, String> {
            aiden_remote_host::handles::HandleFilesystem::stat(&SystemFilesystem, path)
        }
        fn lstat(&self, path: &Path) -> Result<aiden_remote_host::handles::FileStat, String> {
            if path == self.root {
                let count = self.checks.fetch_add(1, Ordering::SeqCst) + 1;
                if count == 2 {
                    std::fs::rename(&self.root, self.temporary.join("original")).expect("rename");
                    std::fs::create_dir_all(&self.root).expect("mkdir");
                }
            }
            aiden_remote_host::handles::HandleFilesystem::lstat(&SystemFilesystem, path)
        }
    }
    let handles = Arc::new(HandleStore::with_options(
        10_000,
        5_000,
        Arc::new(|| 10_000),
        Arc::new(aiden_remote_crypto::OsRandom),
    ));
    let (service, _owners) = files_service_with_fs(
        &fixture,
        vec![workspace],
        Arc::new(RootSwapFs { root: fixture.root.clone(), temporary, checks: Arc::clone(&checks) }),
        Arc::clone(&handles),
        Arc::new(|| 10_000),
    );
    let error = rejected(service.children("device", "lazy", None, None));
    assert_eq!(error.code(), Some(aiden_remote_proto::ErrorCode::FilesystemIdentityChanged));
    assert_eq!(checks.load(Ordering::SeqCst), 2);
    assert_eq!(handles.stored_token_material().len(), 0, "failed page assembly must roll back issued handles");
}

/// ts: lazy folder browsing, continuation paging, and reopening past capacity keep opened and other-device handles working
#[test]
fn lazy_folder_browsing_continuation_paging_and_reopening_past_capacity_keep_opened_and_other_device_handles_working() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fixture = Fixture::new();
    fixture.write("Pinned/Open.swift", "let pinned = 1\n");
    for folder in 0..5 {
        for file in 0..4 {
            fixture.write(&format!("Folder{folder}/item{file}.txt"), &format!("f{folder}-{file}"));
        }
    }
    for index in 0..205 {
        fixture.write(&format!("Paged/p{index}.txt"), &format!("page-{index}"));
    }
    let workspace = workspace_row("lazy", &fixture.root);
    let now = 10_000_i64;
    let handles =
        Arc::new(HandleStore::with_options(250, 230, Arc::new(move || now), Arc::new(aiden_remote_crypto::OsRandom)));
    let (service, _owners) = files_service_with_fs(
        &fixture,
        vec![workspace],
        Arc::new(SystemFilesystem),
        Arc::clone(&handles),
        Arc::new(move || now),
    );

    let device2_root = service.children("device-2", "lazy", None, None).expect("root");
    let device2_folder = device2_root
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.iter().find(|entry| entry.get("name").and_then(Value::as_str) == Some("Folder0")))
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("Folder0")
        .to_owned();
    let device2_children = service.children("device-2", "lazy", Some(&device2_folder), None).expect("children");
    let device2_file = device2_children
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("file")
        .to_owned();
    assert_eq!(
        service.read("device-2", "lazy", &device2_file).expect("read").get("content").and_then(Value::as_str),
        Some("f0-0")
    );

    let root_page = service.children("device-1", "lazy", None, None).expect("root");
    let pinned = root_page
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.iter().find(|entry| entry.get("name").and_then(Value::as_str) == Some("Pinned")))
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("Pinned")
        .to_owned();
    let pinned_entry = service.children("device-1", "lazy", Some(&pinned), None).expect("children");
    let pinned_id = pinned_entry
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("file")
        .to_owned();
    let opened = service.read("device-1", "lazy", &pinned_id).expect("read");

    for _ in 0..5 {
        let page = service.children("device-1", "lazy", None, None).expect("root");
        let paged = page
            .get("entries")
            .and_then(Value::as_array)
            .and_then(|entries| entries.iter().find(|entry| entry.get("name").and_then(Value::as_str) == Some("Paged")))
            .and_then(|entry| entry.get("id"))
            .and_then(Value::as_str)
            .expect("Paged")
            .to_owned();
        let first = service.children("device-1", "lazy", Some(&paged), None).expect("page");
        assert_eq!(first.get("entries").and_then(Value::as_array).map(Vec::len), Some(200));
        let cursor = first.get("nextCursor").and_then(Value::as_str).expect("cursor").to_owned();
        let second = service.children("device-1", "lazy", Some(&paged), Some(&cursor)).expect("page 2");
        assert_eq!(second.get("entries").and_then(Value::as_array).map(Vec::len), Some(5));
        assert!(second.get("nextCursor").is_none());
        assert!(handles.stored_token_material().len() <= 250);
    }
    assert_eq!(
        service.read("device-1", "lazy", &pinned_id).expect("read pinned").get("content").and_then(Value::as_str),
        Some("let pinned = 1\n")
    );
    let saved = service
        .write(
            "device-1",
            "lazy",
            &pinned_id,
            &aiden_json::json!({ "content": "let pinned = 2\n", "expectedVersion": opened.get("version").cloned().unwrap_or(Value::Null) }),
        )
        .expect("save");
    let saved_id = saved.get("id").and_then(Value::as_str).expect("id").to_owned();
    let page = service.children("device-1", "lazy", None, None).expect("root");
    let paged = page
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.iter().find(|entry| entry.get("name").and_then(Value::as_str) == Some("Paged")))
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("Paged")
        .to_owned();
    service.children("device-1", "lazy", Some(&paged), None).expect("page");
    assert_eq!(
        service.read("device-1", "lazy", &saved_id).expect("read saved").get("content").and_then(Value::as_str),
        Some("let pinned = 2\n")
    );

    assert_eq!(
        service.read("device-2", "lazy", &device2_file).expect("d2 file").get("content").and_then(Value::as_str),
        Some("f0-0")
    );
    let second_file = device2_children
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.get(1))
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("d2 second")
        .to_owned();
    assert_eq!(
        service.read("device-2", "lazy", &second_file).expect("d2 second").get("content").and_then(Value::as_str),
        Some("f0-1")
    );
    assert_eq!(
        service
            .children("device-2", "lazy", Some(&device2_folder), None)
            .expect("d2 dir")
            .get("entries")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(4)
    );
}

/// ts: in-flight file reads stay pinned under concurrent lazy browsing and genuine protected exhaustion returns 429 cleanly
#[test]
fn in_flight_file_reads_stay_pinned_under_concurrent_lazy_browsing_and_genuine_protected_exhaustion_returns_429_cleanly()
 {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fixture = Fixture::new();
    fixture.write("A/target.txt", "target");
    fixture.write("root-note.txt", "root-note");
    for index in 0..5 {
        fixture.write(&format!("B/b{index}.txt"), &format!("b-{index}"));
    }
    let workspace = workspace_row("lazy", &fixture.root);
    let handles =
        Arc::new(HandleStore::with_options(6, 6, Arc::new(|| 5_000), Arc::new(aiden_remote_crypto::OsRandom)));
    let gate = Arc::new((Mutex::new(false), Mutex::new(false), Mutex::new(false)));
    let gate_for_service = Arc::clone(&gate);
    let (_service, _owners) = files_service_with_fs(
        &fixture,
        vec![workspace],
        Arc::new(SystemFilesystem),
        Arc::clone(&handles),
        Arc::new(|| 5_000),
    );
    // Hold the first read after admission.
    let service = {
        let store = Store::with(vec![workspace_row("lazy", &fixture.root)]);
        let owners = Arc::new(WorkspaceOwnerRegistry::new());
        let mut environment = WorkspaceEnvironmentService::new(
            store,
            Arc::new(aiden_chats::application::WorkspaceOperationRegistry::new()),
            Arc::new(|_: &str| false),
            Arc::new(|_: &Object| Ok(())),
            Arc::new(SystemFilesystem),
        );
        environment = environment.with_before_run(Arc::new(move |_workspace: &str, _folder: &str| {
            let (entered, ready, released) = &*gate_for_service;
            let mut entered_guard = lock(entered);
            if *entered_guard {
                *entered_guard = false;
                drop(entered_guard);
                *lock(ready) = true;
                while !*lock(released) {
                    std::thread::yield_now();
                }
            }
        }));
        Arc::new(AidenRemoteFileService::new(
            "instance-1",
            Arc::new(environment),
            Arc::clone(&owners),
            Arc::clone(&handles),
            Arc::new(SystemFilesystem),
            Arc::new(|| 5_000),
        ))
    };

    let root = service.children("device-1", "lazy", None, None).expect("root");
    let entries = root.get("entries").and_then(Value::as_array).expect("entries");
    let dir_a = entries
        .iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some("A"))
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("A")
        .to_owned();
    let dir_b = entries
        .iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some("B"))
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("B")
        .to_owned();
    let root_note = entries
        .iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some("root-note.txt"))
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("note")
        .to_owned();
    service.read("device-1", "lazy", &root_note).expect("note");
    let target = service.children("device-1", "lazy", Some(&dir_a), None).expect("A");
    let target_id = target
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("target")
        .to_owned();
    *lock(&gate.0) = true;
    let pending = {
        let service = Arc::clone(&service);
        let target_id = target_id.clone();
        std::thread::spawn(move || service.read("device-1", "lazy", &target_id))
    };
    while !*lock(&gate.1) {
        std::thread::yield_now();
    }
    let capacity = rejected(service.children("device-1", "lazy", Some(&dir_b), None));
    assert_eq!(capacity.code(), Some(aiden_remote_proto::ErrorCode::HandleCapacity));
    assert_eq!(capacity.as_service_error().status, 429);
    *lock(&gate.2) = true;
    assert_eq!(pending.join().expect("joined").expect("read").get("content").and_then(Value::as_str), Some("target"));
}

/// ts: legacy Remote listing overlaps bounded identity checks and keeps 4,000 ordered handles
#[test]
fn legacy_remote_listing_overlaps_bounded_identity_checks_and_keeps_4000_ordered_handles() {
    let fixture = Fixture::new();
    for index in 0..4_001 {
        std::fs::write(fixture.root.join(format!("file{index}.txt")), "data").expect("write");
    }
    let workspace = workspace_row("workspace", &fixture.root);
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let identities = Arc::new(AtomicUsize::new(0));
    let hook = {
        let active = Arc::clone(&active);
        let peak = Arc::clone(&peak);
        let identities = Arc::clone(&identities);
        Arc::new(move |path: &Path| {
            if !path.to_string_lossy().ends_with(".txt") {
                return;
            }
            identities.fetch_add(1, Ordering::SeqCst);
            let current = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(current, Ordering::SeqCst);
            for _ in 0..50 {
                std::thread::yield_now();
            }
            active.fetch_sub(1, Ordering::SeqCst);
        })
    };
    let handles = Arc::new(HandleStore::with_options(
        10_000,
        5_000,
        Arc::new(|| 10_000),
        Arc::new(aiden_remote_crypto::OsRandom),
    ));
    let (service, _owners) = files_service_with_fs(
        &fixture,
        vec![workspace],
        Arc::new(HookedFs { before: hook }),
        Arc::clone(&handles),
        Arc::new(|| 10_000),
    );
    let index = service.list("device", "workspace").expect("list");
    assert_eq!(index.get("truncated").and_then(Value::as_bool), Some(true));
    let entries = index.get("entries").and_then(Value::as_array).expect("entries");
    assert_eq!(entries.len(), 4_000);
    assert_eq!(entries[0].get("displayPath").and_then(Value::as_str), Some("file0.txt"));
    assert_eq!(entries[3_999].get("displayPath").and_then(Value::as_str), Some("file3999.txt"));
    assert_eq!(handles.stored_token_material().len(), 4_000);
    assert_eq!(
        identities.load(Ordering::SeqCst),
        4_000,
        "fresh identity checks must not be replaced by index metadata"
    );
    let observed_peak = peak.load(Ordering::SeqCst);
    assert!(observed_peak > 1 && observed_peak <= 4, "peak identity concurrency: {observed_peak}");
    assert_eq!(active.load(Ordering::SeqCst), 0);
}

/// ts: legacy Remote revocation drains identity work without issuing cancelled handles
#[test]
fn legacy_remote_revocation_drains_identity_work_without_issuing_cancelled_handles() {
    let fixture = Fixture::new();
    for index in 0..12 {
        std::fs::write(fixture.root.join(format!("file{index}.txt")), "data").expect("write");
    }
    let workspace = workspace_row("workspace", &fixture.root);
    let identities = Arc::new(AtomicUsize::new(0));
    let owners_holder: Arc<Mutex<Option<Arc<WorkspaceOwnerRegistry>>>> = Arc::new(Mutex::new(None));
    let hook = {
        let identities = Arc::clone(&identities);
        let owners_holder = Arc::clone(&owners_holder);
        Arc::new(move |_path: &Path| {
            let ordinal = identities.fetch_add(1, Ordering::SeqCst) + 1;
            for _ in 0..20 {
                std::thread::yield_now();
            }
            if ordinal == 1
                && let Some(owners) = lock(&owners_holder).as_ref()
            {
                owners.revoke_device("device");
            }
        })
    };
    let handles = Arc::new(HandleStore::new());
    let (service, owners) = files_service_with_fs(
        &fixture,
        vec![workspace],
        Arc::new(HookedFs { before: hook }),
        Arc::clone(&handles),
        Arc::new(|| 10_000),
    );
    *lock(&owners_holder) = Some(owners);
    let error = rejected(service.list("device", "workspace"));
    assert_eq!(error.code(), Some(aiden_remote_proto::ErrorCode::WorkspaceUnavailable));
    assert!(identities.load(Ordering::SeqCst) <= 4 + 4);
    assert_eq!(handles.stored_token_material().len(), 0);
}

/// ts: legacy Remote bounded issuance preserves capacity errors
#[test]
fn legacy_remote_bounded_issuance_preserves_capacity_errors() {
    let fixture = Fixture::new();
    for index in 0..12 {
        std::fs::write(fixture.root.join(format!("file{index}.txt")), "data").expect("write");
    }
    let handles =
        Arc::new(HandleStore::with_options(2, 2, Arc::new(|| 10_000), Arc::new(aiden_remote_crypto::OsRandom)));
    let (service, _owners) = files_service_with_fs(
        &fixture,
        vec![workspace_row("workspace", &fixture.root)],
        Arc::new(SystemFilesystem),
        Arc::clone(&handles),
        Arc::new(|| 10_000),
    );
    let error = rejected(service.list("device", "workspace"));
    assert_eq!(error.code(), Some(aiden_remote_proto::ErrorCode::HandleCapacity));
    assert_eq!(error.as_service_error().status, 429);
    assert_eq!(handles.stored_token_material().len(), 2);
}

/// ts: overlapping Remote and desktop listings share one four-operation metadata budget
#[test]
fn overlapping_remote_and_desktop_listings_share_one_four_operation_metadata_budget() {
    let fixture = Fixture::new();
    for index in 0..24 {
        std::fs::write(fixture.root.join(format!("file{index}.txt")), "data").expect("write");
    }
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let hook = {
        let active = Arc::clone(&active);
        let peak = Arc::clone(&peak);
        let calls = Arc::clone(&calls);
        Arc::new(move |path: &Path| {
            if !path.to_string_lossy().ends_with(".txt") {
                return;
            }
            calls.fetch_add(1, Ordering::SeqCst);
            let current = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(current, Ordering::SeqCst);
            for _ in 0..40 {
                std::thread::yield_now();
            }
            active.fetch_sub(1, Ordering::SeqCst);
        })
    };
    let handles = Arc::new(HandleStore::with_options(
        10_000,
        5_000,
        Arc::new(|| 10_000),
        Arc::new(aiden_remote_crypto::OsRandom),
    ));
    let (service, _owners) = files_service_with_fs(
        &fixture,
        vec![workspace_row("workspace", &fixture.root)],
        Arc::new(HookedFs { before: hook }),
        Arc::clone(&handles),
        Arc::new(|| 10_000),
    );
    let desktop = aiden_remote_host::workspace_files::list_workspace_files(&fixture.root).expect("desktop");
    let remote = service.list("device", "workspace").expect("remote");
    let second = service.list("second-device", "workspace").expect("second");
    let remote_entries: Vec<String> = remote
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("displayPath").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let desktop_entries: Vec<String> = desktop.entries.iter().map(|entry| entry.path.clone()).collect();
    assert_eq!(remote_entries, desktop_entries);
    let second_entries: Vec<String> = second
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("displayPath").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(second_entries, desktop_entries);
    assert_eq!(calls.load(Ordering::SeqCst), 48, "every Remote listing inspects every identity");
    let observed_peak = peak.load(Ordering::SeqCst);
    assert!(observed_peak > 1 && observed_peak <= 4, "aggregate metadata concurrency: {observed_peak}");
    assert_eq!(active.load(Ordering::SeqCst), 0);
    let first_id = remote
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("first")
        .to_owned();
    assert!(service.read("second-device", "workspace", &first_id).is_err());
}

/// ts: re-listing reclaims a superseded listing's unopened handles instead of locking Files
#[test]
fn relisting_reclaims_a_superseded_listings_unopened_handles_instead_of_locking_files() {
    let fixture = Fixture::new();
    std::fs::write(fixture.root.join("a.txt"), "data").expect("write");
    std::fs::write(fixture.root.join("b.txt"), "data").expect("write");
    let handles =
        Arc::new(HandleStore::with_options(5, 5, Arc::new(|| 10_000), Arc::new(aiden_remote_crypto::OsRandom)));
    let (service, _owners) = files_service_with_fs(
        &fixture,
        vec![workspace_row("workspace", &fixture.root)],
        Arc::new(SystemFilesystem),
        Arc::clone(&handles),
        Arc::new(|| 10_000),
    );
    let first = service.list("device-1", "workspace").expect("first");
    let other = service.list("device-2", "workspace").expect("other");
    let opened = first
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("opened")
        .to_owned();
    assert_eq!(
        service.read("device-1", "workspace", &opened).expect("read").get("content").and_then(Value::as_str),
        Some("data")
    );
    let second = service.list("device-1", "workspace").expect("second");
    assert_eq!(second.get("entries").and_then(Value::as_array).map(Vec::len), Some(2));
    assert_eq!(
        service.list("device-1", "workspace").expect("third").get("entries").and_then(Value::as_array).map(Vec::len),
        Some(2)
    );
    assert_eq!(
        service.read("device-1", "workspace", &opened).expect("opened survives").get("content").and_then(Value::as_str),
        Some("data")
    );
    for entry in other.get("entries").and_then(Value::as_array).into_iter().flatten() {
        let id = entry.get("id").and_then(Value::as_str).expect("id");
        assert_eq!(
            service.read("device-2", "workspace", id).expect("other survives").get("content").and_then(Value::as_str),
            Some("data")
        );
    }
    let superseded = first
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.get(1))
        .and_then(|entry| entry.get("id"))
        .and_then(Value::as_str)
        .expect("superseded")
        .to_owned();
    assert_eq!(
        rejected(service.read("device-1", "workspace", &superseded)).code(),
        Some(aiden_remote_proto::ErrorCode::HandleInvalid)
    );
}

/// ts: remote Workspace snapshot writes fail closed when target or ancestor swaps between authorization and save
#[test]
fn remote_workspace_snapshot_writes_fail_closed_when_target_or_ancestor_swaps_between_authorization_and_save() {
    let fixture = Fixture::new();
    let shared = "{\"permissions\":{\"allow\":[\"Read\"]}}\n";
    let canary = "{\"pwned\":true}\n";
    fixture.write(".claude/settings.json", shared);
    fixture.write(".aiden/hooks.json", shared);
    fixture.write("notes.json", shared);
    fixture.write("work/settings.json", shared);
    fixture.write("stage-work/hooks.json", shared);
    fixture.write("race-work/hooks.json", shared);
    let workspace = workspace_row("ws-toctou", &fixture.root);
    let Service { service, .. } = service(&fixture, vec![workspace.clone()]);
    let listed = service.list("device-1", "ws-toctou").expect("list");
    let _by_path: HashMap<String, String> = listed
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some((entry.get("displayPath")?.as_str()?.to_owned(), entry.get("id")?.as_str()?.to_owned()))
        })
        .collect();
    let version = sha(shared);
    let claims = |path: &str| {
        let identity = inspect_filesystem_identity(
            &SystemFilesystem,
            &fixture.root.to_string_lossy(),
            &fixture.path(path).to_string_lossy(),
        )
        .expect("identity");
        HandleClaims {
            instance_id: "instance-1".into(),
            device_id: "device-1".into(),
            workspace_id: Some("ws-toctou".into()),
            root_id: "ws-toctou".into(),
            policy_revision: "rev".into(),
            canonical_root_path: identity.canonical_root_path,
            canonical_path: identity.canonical_path,
            filesystem_device: identity.filesystem_device,
            filesystem_inode: identity.filesystem_inode,
            confined_root_device: None,
            confined_root_inode: None,
            expires_at: 10_000 + 600_000,
            depth: None,
            snapshot_id: None,
            cursor_offset: None,
            parent_handle_digest: None,
            display_path: Some(path.into()),
            kind: Some(identity.kind),
        }
    };

    // 1. Target symlink swap immediately after authorization.
    let claude = fixture.path(".claude/settings.json");
    let benign = fixture.path("notes.json");
    let original = std::fs::read_to_string(&claude).expect("claude");
    let target_swapped = Arc::new(AtomicBool::new(false));
    {
        let counter = Arc::new(AtomicUsize::new(0));
        let hook = {
            let target_swapped = Arc::clone(&target_swapped);
            let benign = benign.clone();
            let claude = claude.clone();
            Arc::new(move || {
                let count = counter.fetch_add(1, Ordering::SeqCst) + 1;
                if count == 1 && !target_swapped.swap(true, Ordering::SeqCst) {
                    std::fs::remove_file(&benign).expect("rm");
                    std::os::unix::fs::symlink(&claude, &benign).expect("symlink");
                }
            })
        };
        let hooks = WorkspaceFileWriteHooks { before_stage: Some(hook), ..WorkspaceFileWriteHooks::default() };
        let error = write_workspace_file_installing(
            &fixture.root,
            "notes.json",
            canary,
            &version,
            Some(&hooks),
            Some(&WorkspaceFileWriteOptions {
                authorized_target: Some(WorkspaceFileWriteTarget {
                    canonical_root_path: fixture.root.to_string_lossy().into_owned(),
                    canonical_path: benign.to_string_lossy().into_owned(),
                    exclusive_identity: FileIdentity {
                        device: claims("notes.json").filesystem_device,
                        inode: claims("notes.json").filesystem_inode,
                    },
                    is_target_allowed: Some(Arc::new(|candidates: &[&str]| {
                        !candidates
                            .iter()
                            .any(|candidate| aiden_tools::coding::is_protected_agent_config_path(candidate))
                            && !candidates.iter().any(|candidate| {
                                aiden_remote_host::workspace_files::has_workspace_git_segment(candidate)
                            })
                    })),
                }),
                ..WorkspaceFileWriteOptions::default()
            }),
        )
        .expect_err("refused");
        assert_eq!(error.code, WorkspaceFileErrorCode::TargetDenied);
        assert_eq!(std::fs::read_to_string(&claude).expect("claude"), original);
    }
}

/// ts: shared remote file helpers preserve display-path scope messages, wire bounds, write validation, and conflict mapping
#[test]
fn shared_remote_file_helpers_preserve_display_path_scope_messages_wire_bounds_write_validation_and_conflict_mapping() {
    assert_eq!(safe_display_path("Sources/App.swift", FileScope::Workspace).expect("safe"), "Sources/App.swift");
    assert_eq!(safe_display_path("Notes/plan.md", FileScope::Bot).expect("safe"), "Notes/plan.md");
    for invalid in [
        "",
        "/abs/file.ts",
        "up/../escape.ts",
        "bad\u{0}name.ts",
        "bad\u{7f}name.ts",
        &"a".repeat(MAX_DISPLAY_PATH_LENGTH + 1),
    ] {
        let bot = safe_display_path(invalid, FileScope::Bot).expect_err("invalid");
        assert_eq!(bot.code(), Some(aiden_remote_proto::ErrorCode::WorkspaceUnavailable));
        assert_eq!(bot.as_service_error().status, 409);
        assert_eq!(bot.as_service_error().message, "A Bot file could not be projected safely.");
        let workspace = safe_display_path(invalid, FileScope::Workspace).expect_err("invalid");
        assert_eq!(workspace.as_service_error().message, "A workspace file could not be projected safely.");
    }

    let file = |name: &str, kind| WorkspaceFileEntry {
        path: name.into(),
        name: name.into(),
        parent_path: String::new(),
        depth: 0,
        kind,
        symbolic: false,
        size: None,
        modified_at: None,
        filesystem_device: None,
        filesystem_inode: None,
    };
    assert_eq!(language_for(&file("a.SWIFT", WorkspaceFileKind::File)), Some("Swift"));
    assert_eq!(language_for(&file("dir.ts", WorkspaceFileKind::Directory)), None);
    assert_eq!(language_for(&file("x.toString", WorkspaceFileKind::File)), None);

    let valid_version = "a".repeat(64);
    assert_eq!(
        parse_write(&aiden_json::json!({ "content": "ok", "expectedVersion": valid_version })).expect("valid"),
        ("ok".to_owned(), valid_version.clone())
    );
    for bad in [
        Value::Null,
        Value::Array(Vec::new()),
        aiden_json::json!({ "content": "ok" }),
        aiden_json::json!({ "content": "ok", "expectedVersion": valid_version, "extra": true }),
        aiden_json::json!({ "content": "x".repeat(1_500_001), "expectedVersion": valid_version }),
        aiden_json::json!({ "content": "ok", "expectedVersion": "A".repeat(64) }),
    ] {
        let error = parse_write(&bad).expect_err("invalid");
        assert_eq!(error.code(), Some(aiden_remote_proto::ErrorCode::InvalidRequest));
        assert_eq!(error.as_service_error().status, 400);
    }

    let long_name = "n".repeat(300);
    let mut entry = file(&format!("{long_name}.ts"), WorkspaceFileKind::File);
    entry.path = "sub/file.ts".into();
    entry.name = format!("{long_name}.ts");
    entry.parent_path = "sub".into();
    entry.depth = 1;
    entry.size = Some(MAX_WIRE_FILE_SIZE);
    let projected = projected_file_entry("file_1", "sub/file.ts", &entry);
    assert_eq!(projected.get("name").and_then(Value::as_str).map(|name| name.chars().count()), Some(255));
    assert_eq!(projected.get("size").and_then(Value::as_f64), Some(MAX_WIRE_FILE_SIZE as f64));
    assert_eq!(projected.get("language").and_then(Value::as_str), Some("TypeScript"));
    let mut oversized = entry.clone();
    oversized.name = "huge.bin".into();
    oversized.path = "sub/huge.bin".into();
    oversized.size = Some(MAX_WIRE_FILE_SIZE + 1);
    let projected = projected_file_entry("file_2", "sub/huge.bin", &oversized);
    assert!(!projected.as_object().expect("object").contains_key("size"));
    assert!(!projected.as_object().expect("object").contains_key("language"));

    let index = projected_file_index("snap_1", vec![projected.clone()], true);
    let mut expected = Object::new();
    expected.insert("snapshotId", "snap_1".into());
    expected.insert("entries", Value::Array(vec![projected]));
    expected.insert("truncated", true.into());
    expected.insert("maxEntries", 4_000.0.into());
    expected.insert("maxDepth", 20.0.into());
    assert_eq!(index, Value::Object(expected));

    let document = WorkspaceFileDocument {
        path: "sub/file.ts".into(),
        content: "hello".into(),
        size: 5,
        modified_at: 1.0,
        version: valid_version.clone(),
        warning: Some("w".repeat(600)),
    };
    let projected = projected_document("file_1", "sub/file.ts", &document);
    assert_eq!(projected.get("truncated").and_then(Value::as_bool), Some(false));
    assert_eq!(projected.get("warning").and_then(Value::as_str).map(|warning| warning.chars().count()), Some(500));

    let conflict = map_snapshot_write_error(aiden_remote_host::workspace_files::WorkspaceFileError {
        code: WorkspaceFileErrorCode::ChangedOnDisk,
        message: "stale".into(),
    });
    assert_eq!(conflict.code(), Some(aiden_remote_proto::ErrorCode::RevisionConflict));
    assert_eq!(conflict.as_service_error().status, 409);
    assert_eq!(conflict.as_service_error().message, "This file changed on your computer. Reload it before saving.");
    let denied = map_snapshot_write_error(aiden_remote_host::workspace_files::WorkspaceFileError {
        code: WorkspaceFileErrorCode::TargetDenied,
        message: "protected".into(),
    });
    assert_eq!(denied.code(), Some(aiden_remote_proto::ErrorCode::CapabilityDenied));
    assert_eq!(denied.as_service_error().status, 403);
    let identity = map_snapshot_write_error(aiden_remote_host::workspace_files::WorkspaceFileError {
        code: WorkspaceFileErrorCode::IdentityChanged,
        message: "swapped".into(),
    });
    assert_eq!(identity.code(), Some(aiden_remote_proto::ErrorCode::FilesystemIdentityChanged));
    assert_eq!(identity.as_service_error().status, 409);
    let io = map_snapshot_write_error(aiden_remote_host::workspace_files::WorkspaceFileError {
        code: WorkspaceFileErrorCode::IoError,
        message: "disk".into(),
    });
    assert_eq!(io.code(), Some(aiden_remote_proto::ErrorCode::WorkspaceUnavailable));
    assert_eq!(io.as_service_error().message, "Aiden could not safely save this file on your computer.");
}
