//! port-of: main/services/aiden-remote-workspace-browser.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "the parity harness fails loudly")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_remote_crypto::OsRandom;
use aiden_remote_host::browser::{ApprovedRootsPort, BrowserOptions, RemoteWorkspaceBrowserService};
use aiden_remote_host::handles::{
    ApprovedRootView, HandleFilesystem, HandleStore, ManualClock, ROOT_POLICY_REVISION, SystemFilesystem,
    verify_approved_root_identity,
};
use aiden_remote_host::ports::WorkspaceBrowserPort;
use aiden_remote_host::workspaces::WorkspaceSelectionPort;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;

struct Fixture {
    service: RemoteWorkspaceBrowserService,
    root: ApprovedRootView,
    root_path: String,
    roots: Arc<Mutex<Vec<ApprovedRootView>>>,
    clock: Arc<ManualClock>,
    temporary: PathBuf,
}

impl Fixture {
    fn set_roots(&self, roots: Vec<ApprovedRootView>) {
        *self.roots.lock().unwrap() = roots;
    }

    fn advance(&self, ms: i64) {
        self.clock.advance(ms);
    }
}

struct RootsPort {
    roots: Arc<Mutex<Vec<ApprovedRootView>>>,
    approval_store: PathBuf,
}

impl ApprovedRootsPort for RootsPort {
    fn approved_roots(&self) -> HostResult<Vec<ApprovedRootView>> {
        Ok(self.roots.lock().unwrap().clone())
    }

    fn approval_store(&self) -> PathBuf {
        self.approval_store.clone()
    }
}

static NEXT: AtomicUsize = AtomicUsize::new(1);

fn fixture() -> Fixture {
    let temporary = std::env::temp_dir().join(format!(
        "aiden-browser-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&temporary).unwrap();
    let temporary = std::fs::canonicalize(&temporary).unwrap();
    let root_directory = temporary.join("Approved");
    let outside_directory = temporary.join("Outside");
    std::fs::create_dir_all(&root_directory).unwrap();
    std::fs::create_dir_all(&outside_directory).unwrap();
    let root_path = std::fs::canonicalize(&root_directory).unwrap();
    let outside = std::fs::canonicalize(&outside_directory).unwrap();
    std::fs::create_dir_all(root_path.join("Alpha")).unwrap();
    std::fs::create_dir_all(root_path.join("Beta")).unwrap();
    std::fs::create_dir_all(root_path.join(".Hidden")).unwrap();
    std::fs::create_dir_all(root_path.join("Library")).unwrap();
    std::fs::write(root_path.join("file.txt"), "not a directory").unwrap();
    std::os::unix::fs::symlink(&outside, root_path.join("Escape")).unwrap();
    let root_path = root_path.to_string_lossy().into_owned();
    let filesystem = SystemFilesystem;
    let identity = filesystem.stat(Path::new(&root_path)).unwrap();
    let root = ApprovedRootView {
        id: "root-1".into(),
        label: "Projects".into(),
        folder_path: root_path.clone(),
        device: identity.device.to_string(),
        inode: identity.inode.to_string(),
        policy_revision: ROOT_POLICY_REVISION.into(),
        created_at: 1,
        bots_only: false,
    };
    let roots = Arc::new(Mutex::new(vec![root.clone()]));
    let clock = ManualClock::new(1_000);
    let service = RemoteWorkspaceBrowserService::new(BrowserOptions {
        instance_id: "instance-1".into(),
        roots: Arc::new(RootsPort { roots: Arc::clone(&roots), approval_store: temporary.clone() }),
        handles: Arc::new(HandleStore::with_options(10_000, 5_000, ManualClock::function(&clock), Arc::new(OsRandom))),
        filesystem: Arc::new(SystemFilesystem),
        now: ManualClock::function(&clock),
    });
    Fixture { service, root, root_path, roots, clock, temporary }
}

fn code(error: &HostError) -> Option<ErrorCode> {
    error.code()
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or_else(|| panic!("missing {key}"))
}

fn cleanup(fixture: &Fixture) {
    let _ = std::fs::remove_dir_all(&fixture.temporary);
}

/// ts: a Bot-only root is absent from listings and previously issued handles stop working
#[test]
fn a_bot_only_root_is_absent_from_listings_and_previously_issued_handles_stop_working() {
    let app = fixture();
    let handle = field(&app.service.list_roots("phone").unwrap(), "roots").as_array().unwrap()[0]
        .get("location")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    app.set_roots(vec![ApprovedRootView { bots_only: true, ..app.root.clone() }]);
    assert_eq!(field(&app.service.list_roots("phone").unwrap(), "roots"), &Value::Array(Vec::new()));
    let error = app.service.list_children("phone", &handle, None).unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::RootPolicyChanged));
    cleanup(&app);
}

/// ts: approved-root browsing exposes only opaque directory entries and consumes selections once
#[test]
fn approved_root_browsing_exposes_only_opaque_directory_entries_and_consumes_selections_once() {
    let app = fixture();
    let roots = app.service.list_roots("device-1").unwrap();
    let listed = field(&roots, "roots").as_array().unwrap();
    assert_eq!(listed.len(), 1);
    let location = listed[0].get("location").and_then(Value::as_str).unwrap().to_owned();
    assert!(location.starts_with("loc_"));
    assert_eq!(location.len(), 4 + 43);
    assert!(!aiden_json::to_string(&roots).contains(&app.root_path));

    let page = app.service.list_children("device-1", &location, None).unwrap();
    let names: Vec<&str> = field(&page, "entries")
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry.get("name").and_then(Value::as_str).unwrap())
        .collect();
    assert_eq!(names, vec!["Alpha", "Beta"]);
    for entry in field(&page, "entries").as_array().unwrap() {
        let entry_location = entry.get("location").and_then(Value::as_str).unwrap();
        assert_eq!(entry_location.len(), 4 + 43);
        assert!(entry_location.starts_with("loc_"));
    }
    assert!(!aiden_json::to_string(&page).contains(&app.root_path));

    let alpha =
        field(&page, "entries").as_array().unwrap()[0].get("location").and_then(Value::as_str).unwrap().to_owned();
    let selection = app.service.create_selection("device-1", &alpha).unwrap();
    let token = field(&selection, "selection").as_str().unwrap().to_owned();
    let claims = app.service.consume_selection("device-1", &token).unwrap();
    assert_eq!(claims.canonical_path, format!("{}/Alpha", app.root_path));
    let error = app.service.consume_selection("device-1", &token).unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::HandleInvalid));
    cleanup(&app);
}

/// ts: browser handles are device-bound, expire, and fail closed after root-policy removal
#[test]
fn browser_handles_are_device_bound_expire_and_fail_closed_after_root_policy_removal() {
    let app = fixture();
    let location = field(&app.service.list_roots("device-1").unwrap(), "roots").as_array().unwrap()[0]
        .get("location")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    let error = app.service.list_children("device-2", &location, None).unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::HandleWrongDevice));

    let selection = app.service.create_selection("device-1", &location).unwrap();
    let token = field(&selection, "selection").as_str().unwrap().to_owned();
    let consumed = app.service.consume_selection("device-1", &token).unwrap();

    app.set_roots(vec![]);
    let error = app.service.list_children("device-1", &location, None).unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::RootPolicyChanged));
    let error = app.service.revalidate_consumed_selection("device-1", &consumed).unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::RootPolicyChanged));

    app.set_roots(vec![app.root.clone()]);
    let expiring = field(&app.service.list_roots("device-1").unwrap(), "roots").as_array().unwrap()[0]
        .get("location")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    app.advance(10 * 60_000 + 1);
    let error = app.service.list_children("device-1", &expiring, None).unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::HandleExpired));
    cleanup(&app);
}

/// ts: approved-root browsing keeps working after a remount renumbers the volume
#[test]
fn approved_root_browsing_keeps_working_after_a_remount_renumbers_the_volume() {
    let app = fixture();
    let filesystem = SystemFilesystem;
    app.set_roots(vec![ApprovedRootView {
        device: (app.root.device.parse::<u64>().unwrap() + 3).to_string(),
        ..app.root.clone()
    }]);
    assert!(
        verify_approved_root_identity(&filesystem, &app.roots.lock().unwrap()[0], &app.temporary.to_string_lossy())
            .is_some()
    );
    let location = field(&app.service.list_roots("device-1").unwrap(), "roots").as_array().unwrap()[0]
        .get("location")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    let selection = app.service.create_selection("device-1", &location).unwrap();
    let token = field(&selection, "selection").as_str().unwrap().to_owned();
    let claims = app.service.consume_selection("device-1", &token).unwrap();
    assert_eq!(claims.root_id, app.root.id);

    app.set_roots(vec![ApprovedRootView {
        inode: (app.root.inode.parse::<u64>().unwrap() + 1).to_string(),
        ..app.root.clone()
    }]);
    let error = app.service.list_roots("device-1").unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::FilesystemIdentityChanged));
    cleanup(&app);
}

/// ts: an unavailable approved root does not hide the other approved roots
#[test]
fn an_unavailable_approved_root_does_not_hide_the_other_approved_roots() {
    let app = fixture();
    let gone_path = Path::new(&app.root_path).parent().unwrap().join("Gone");
    std::fs::create_dir_all(&gone_path).unwrap();
    let filesystem = SystemFilesystem;
    let gone_identity = filesystem.stat(&gone_path).unwrap();
    let gone = ApprovedRootView {
        id: "root-gone".into(),
        label: "Unplugged".into(),
        folder_path: gone_path.to_string_lossy().into_owned(),
        device: gone_identity.device.to_string(),
        inode: gone_identity.inode.to_string(),
        ..app.root.clone()
    };
    let replaced = ApprovedRootView {
        id: "root-replaced".into(),
        label: "Replaced".into(),
        inode: (app.root.inode.parse::<u64>().unwrap() + 1).to_string(),
        ..app.root.clone()
    };
    app.set_roots(vec![gone, app.root.clone(), replaced]);
    std::fs::remove_dir_all(&gone_path).unwrap();

    let roots = app.service.list_roots("device-1").unwrap();
    let listed = field(&roots, "roots").as_array().unwrap();
    let ids: Vec<&str> = listed.iter().map(|root| root.get("id").and_then(Value::as_str).unwrap()).collect();
    assert_eq!(ids, vec![app.root.id.as_str()]);
    let location = listed[0].get("location").and_then(Value::as_str).unwrap().to_owned();
    let page = app.service.list_children("device-1", &location, None).unwrap();
    let names: Vec<&str> = field(&page, "entries")
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry.get("name").and_then(Value::as_str).unwrap())
        .collect();
    assert_eq!(names, vec!["Alpha", "Beta"]);
    cleanup(&app);
}

/// ts: directory pagination binds cursors to the exact location and snapshot
#[test]
fn directory_pagination_binds_cursors_to_the_exact_location_and_snapshot() {
    let app = fixture();
    for index in 0..205 {
        std::fs::create_dir_all(Path::new(&app.root_path).join(format!("Paged-{index:03}"))).unwrap();
    }
    let location = field(&app.service.list_roots("device-1").unwrap(), "roots").as_array().unwrap()[0]
        .get("location")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    let first = app.service.list_children("device-1", &location, None).unwrap();
    assert_eq!(field(&first, "entries").as_array().unwrap().len(), 200);
    let cursor = field(&first, "nextCursor").as_str().unwrap().to_owned();
    assert!(cursor.starts_with("cur_"));
    assert_eq!(cursor.len(), 4 + 43);
    let second = app.service.list_children("device-1", &location, Some(&cursor)).unwrap();
    assert_eq!(field(&second, "entries").as_array().unwrap().len(), 7);

    std::fs::create_dir_all(Path::new(&app.root_path).join("Snapshot-Changed")).unwrap();
    let error = app.service.list_children("device-1", &location, Some(&cursor)).unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::FilesystemIdentityChanged));
    cleanup(&app);
}
