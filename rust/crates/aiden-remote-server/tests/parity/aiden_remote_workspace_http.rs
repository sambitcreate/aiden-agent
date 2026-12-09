//! port-of: main/services/aiden-remote-workspace-http.test.ts

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_remote_host::browser::{ApprovedRootsPort, BrowserOptions, RemoteWorkspaceBrowserService};
use aiden_remote_host::handles::{ApprovedRootView, HandleStore, SystemFilesystem};
use aiden_remote_host::operations::contract::{IdempotencyLedger, LedgerOptions};
use aiden_remote_host::ports::{WorkspaceManagementPort, WorkspacesPort};
use aiden_remote_host::state::DeviceType;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspaces::{
    RemoteWorkspaceService, WorkspaceApplicationPort, WorkspaceLifecycle, WorkspaceSelectionPort,
    WorkspaceServiceOptions,
};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::{Capability, ErrorCode};
use aiden_remote_server::devices::Devices;
use aiden_remote_server::http::ReplyBody;
use aiden_remote_server::router::{Request, Router, RouterDeps, RouterExtensions};
use aiden_remote_server::sse::SseTiming;
use pretty_assertions::assert_eq;
use tokio_util::sync::CancellationToken;

use super::support::{Auth, CountingRandom, FakeDevices};

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn token() -> String {
    "a".repeat(43)
}

fn request(method: &str, path: &str) -> Request {
    Request::new(method, path)
        .header("authorization", &format!("Bearer {}", token()))
        .header("aiden-protocol-version", "1")
}

fn devices(caps: Vec<Capability>, device_type: DeviceType) -> Arc<FakeDevices> {
    Arc::new(FakeDevices {
        auth: Auth::Valid,
        device_id: "device-1".to_owned(),
        device_type,
        capabilities: caps,
        accepts_bot: false,
        accepts_progress: false,
        blocked: AtomicBool::new(false),
        calls: Arc::new(Mutex::new(Vec::new())),
    })
}

fn deps(devices: Arc<FakeDevices>, shutdown: CancellationToken) -> RouterDeps {
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 10_000);
    RouterDeps {
        instance_id: "instance-1".to_owned(),
        display_name: Arc::new(|| "Studio Mac".to_owned()),
        app_version: "test".to_owned(),
        platform: Some("mac".to_owned()),
        host_platform: "darwin",
        host_kind: "desktop",
        connection_mode: Arc::new(|| "lan".to_owned()),
        devices,
        pairing: None,
        chats: None,
        streams: None,
        workspaces: None,
        models: None,
        usage: None,
        now,
        random: Arc::new(CountingRandom::default()),
        log: Arc::new(|_| {}),
        sse: SseTiming::default(),
        shutdown,
    }
}

fn body(reply: &aiden_remote_server::http::Reply) -> Value {
    match &reply.body {
        ReplyBody::Full(bytes) => aiden_json::parse_bytes(bytes).expect("json"),
        _ => Value::Null,
    }
}

#[derive(Clone)]
struct TestApp {
    workspaces: Arc<Mutex<Vec<Object>>>,
    sequence: Arc<AtomicUsize>,
    clock: Arc<AtomicUsize>,
}

impl TestApp {
    fn new(workspaces: Vec<Object>) -> Self {
        Self {
            workspaces: Arc::new(Mutex::new(workspaces)),
            sequence: Arc::new(AtomicUsize::new(0)),
            clock: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn save(&self, name: &str, permission: &str, folder: Option<PathBuf>) -> Object {
        let index = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
        let clock = self.clock.fetch_add(1, Ordering::SeqCst) + 1;
        let mut row = Object::new();
        row.insert("id", format!("workspace-{index}").as_str().into());
        row.insert("name", name.into());
        if let Some(folder) = folder {
            row.insert("folderPath", folder.to_string_lossy().as_ref().into());
        }
        row.insert("permission", permission.into());
        row.insert("createdAt", (10_000_f64 + clock as f64).into());
        row.insert("updatedAt", (10_000_f64 + clock as f64).into());
        lock(&self.workspaces).push(row.clone());
        row
    }
}

impl WorkspaceApplicationPort for TestApp {
    fn list(&self) -> HostResult<Vec<Object>> {
        Ok(lock(&self.workspaces).clone())
    }
    fn get(&self, workspace_id: &str) -> HostResult<Option<Object>> {
        Ok(lock(&self.workspaces)
            .iter()
            .find(|workspace| workspace.get("id").and_then(Value::as_str) == Some(workspace_id))
            .cloned())
    }
    fn create(&self, name: &str, permission: &str) -> BoxFut<'_, HostResult<Object>> {
        let row = self.save(name, permission, None);
        Box::pin(async move { Ok(row) })
    }
    fn create_scratch(&self) -> BoxFut<'_, HostResult<Object>> {
        let index = self.sequence.load(Ordering::SeqCst) + 1;
        let folder = std::env::temp_dir().join(format!("Scratch-{index}"));
        std::fs::create_dir_all(&folder).expect("scratch");
        let row = self.save("Scratch", "ask", Some(folder));
        Box::pin(async move { Ok(row) })
    }
    fn create_from_folder<'a>(
        &'a self,
        folder_path: &'a str,
        name: Option<&'a str>,
        assert_current: &'a (dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Object>> {
        let canonical = std::fs::canonicalize(folder_path).expect("canonical");
        let metadata = std::fs::metadata(&canonical).expect("metadata");
        #[cfg(unix)]
        let (device, inode) = {
            use std::os::unix::fs::MetadataExt as _;
            (metadata.dev().to_string(), metadata.ino().to_string())
        };
        #[cfg(not(unix))]
        let (device, inode) = (String::new(), String::new());
        let identity = aiden_json::json!({
            "canonicalPath": canonical.to_string_lossy(),
            "filesystemDevice": device,
            "filesystemInode": inode,
        })
        .as_object()
        .cloned()
        .unwrap();
        assert_current(&identity).expect("current");
        let row = self.save(name.unwrap_or("Project"), "ask", Some(canonical));
        Box::pin(async move { Ok(row) })
    }
    fn update(
        &self,
        workspace_id: &str,
        patch: &Object,
        assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<Object> {
        let existing = self.get(workspace_id)?.ok_or_else(|| HostError::msg("missing"))?;
        assert_current(&existing)?;
        let mut next = existing;
        for (key, value) in patch {
            next.insert(key.as_str(), value.clone());
        }
        let clock = self.clock.fetch_add(1, Ordering::SeqCst) + 1;
        next.insert("updatedAt", (10_000 + clock).into());
        if let Some(row) =
            lock(&self.workspaces).iter_mut().find(|row| row.get("id").and_then(Value::as_str) == Some(workspace_id))
        {
            *row = next.clone();
        }
        Ok(next)
    }
    fn remove(
        &self,
        workspace_id: &str,
        assert_current: &(dyn Fn(&Object) -> HostResult<()> + Send + Sync),
    ) -> HostResult<()> {
        let existing = self.get(workspace_id)?.ok_or_else(|| HostError::msg("missing"))?;
        assert_current(&existing)?;
        lock(&self.workspaces).retain(|row| row.get("id").and_then(Value::as_str) != Some(workspace_id));
        Ok(())
    }
}

struct Roots {
    root: ApprovedRootView,
    store: PathBuf,
}

impl ApprovedRootsPort for Roots {
    fn approved_roots(&self) -> HostResult<Vec<ApprovedRootView>> {
        Ok(vec![self.root.clone()])
    }
    fn approval_store(&self) -> PathBuf {
        self.store.clone()
    }
}

struct Lifecycle(Arc<AtomicUsize>);

impl WorkspaceLifecycle for Lifecycle {
    fn registered(&self, _workspace_id: &str, _folder_path: &str) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn removed(&self, _workspace_id: &str) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn ledger() -> IdempotencyLedger {
    let counter = Arc::new(AtomicUsize::new(0));
    IdempotencyLedger::new(
        None,
        LedgerOptions::new(
            Arc::new(|| 10_000),
            Arc::new(move || format!("op_workspace_http_{:017}", counter.fetch_add(1, Ordering::SeqCst))),
        ),
    )
    .expect("ledger")
}

/// ts: HTTP client completes approved-folder selection and revision-checked workspace CRUD
#[tokio::test]
async fn http_client_completes_approved_folder_selection_and_revision_checked_workspace_crud() {
    let temp = tempfile::tempdir().expect("tempdir");
    let approved = temp.path().join("Approved");
    std::fs::create_dir_all(&approved).expect("approved");
    let approved = std::fs::canonicalize(&approved).expect("canonical");
    std::fs::create_dir_all(approved.join("Selected")).expect("selected");
    let marker = approved.join("Selected").join("kept-after-unregister.txt");
    std::fs::write(&marker, "workspace files stay on disk").expect("marker");
    std::process::Command::new("/usr/bin/git")
        .args(["init", "-q"])
        .current_dir(approved.join("Selected"))
        .status()
        .ok();
    let metadata = std::fs::metadata(&approved).expect("stat");
    #[cfg(unix)]
    let (device, inode) = {
        use std::os::unix::fs::MetadataExt as _;
        (metadata.dev().to_string(), metadata.ino().to_string())
    };
    #[cfg(not(unix))]
    let (device, inode) = (String::new(), String::new());

    let application = Arc::new(TestApp::new(vec![
        aiden_json::json!({
            "id": "default",
            "name": "Default",
            "permission": "ask",
            "createdAt": 1,
            "updatedAt": 1,
        })
        .as_object()
        .cloned()
        .unwrap(),
    ]));
    let handles = Arc::new(HandleStore::with_options(
        10_000,
        5_000,
        Arc::new(|| 10_000),
        Arc::new(aiden_remote_crypto::OsRandom),
    ));
    let browser = Arc::new(RemoteWorkspaceBrowserService::new(BrowserOptions {
        instance_id: "instance-1".to_owned(),
        roots: Arc::new(Roots {
            root: ApprovedRootView {
                id: "root-1".to_owned(),
                label: "Projects".to_owned(),
                folder_path: approved.to_string_lossy().into_owned(),
                device: device.clone(),
                inode: inode.clone(),
                policy_revision: "remote-browser-v1:no-hidden-system".to_owned(),
                created_at: 1,
                bots_only: false,
            },
            store: approved.clone(),
        }),
        handles,
        filesystem: Arc::new(SystemFilesystem),
        now: Arc::new(|| 10_000),
    }));
    let selection: Arc<dyn WorkspaceSelectionPort> = browser.clone();
    let watched = Arc::new(AtomicUsize::new(0));
    let service = Arc::new(RemoteWorkspaceService::new(WorkspaceServiceOptions {
        application,
        selection: Some(selection),
        clone: None,
        idempotency: ledger(),
        persist_idempotency: None,
        approval_mode: Arc::new(|| aiden_approvals::approval_mode::ApprovalMode::Ask),
        notify_changed: None,
        git_summaries: None,
        is_workspace_hidden: None,
        filter_visible_workspaces: None,
        supports_clone: false,
        lifecycle: Some(Arc::new(Lifecycle(Arc::clone(&watched)))),
    }));
    let shutdown = CancellationToken::new();
    let router = Arc::new(
        Router::new(deps(
            devices(
                vec![Capability::WorkspaceRead, Capability::WorkspaceBrowse, Capability::WorkspaceManage],
                DeviceType::Mac,
            ),
            shutdown.clone(),
        ))
        .with_extensions(RouterExtensions {
            workspaces: Some(Arc::clone(&service) as Arc<dyn WorkspaceManagementPort>),
            workspace_read: Some(Arc::new(aiden_remote_host::workspace_application::WorkspaceServiceReads(Arc::clone(
                &service,
            ))) as Arc<dyn WorkspacesPort>),
            workspace_browser: Some(browser.clone()),
            ..RouterExtensions::default()
        }),
    );

    let roots = body(&router.handle(request("GET", "/api/aiden/v1/workspace-browser/roots")).await);
    let location = roots
        .get("roots")
        .and_then(Value::as_array)
        .and_then(|roots| roots.first())
        .and_then(|root| root.get("location"))
        .and_then(Value::as_str)
        .expect("location")
        .to_owned();
    let page = body(
        &router.handle(request("GET", &format!("/api/aiden/v1/workspace-browser/children?location={location}"))).await,
    );
    let names: Vec<String> = page
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(names, vec!["Selected"]);
    let child_location = page
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("location"))
        .and_then(Value::as_str)
        .expect("child location")
        .to_owned();
    let selection_response = router
        .handle(
            request("POST", "/api/aiden/v1/workspace-browser/selections")
                .json(&aiden_json::json!({ "location": child_location })),
        )
        .await;
    assert_eq!(selection_response.status, 201);
    let selection_token =
        body(&selection_response).get("selection").and_then(Value::as_str).expect("selection").to_owned();

    let created = router
        .handle(
            request("POST", "/api/aiden/v1/workspaces").header("idempotency-key", "workspace-http-create-0001").json(
                &aiden_json::json!({
                    "mode": "selected-folder",
                    "selection": selection_token,
                    "name": "Remote Selected",
                }),
            ),
        )
        .await;
    assert_eq!(created.status, 201);
    let created = body(&created);
    assert_eq!(created.get("name").and_then(Value::as_str), Some("Remote Selected"));
    assert_eq!(created.get("hasFolder").and_then(Value::as_bool), Some(true));
    assert!(!aiden_json::to_string(&created).contains(&*approved.to_string_lossy()));
    assert_eq!(watched.load(Ordering::SeqCst), 1, "a Remote create is observed by the workspace watcher");
    let created_id = created.get("id").and_then(Value::as_str).expect("id").to_owned();
    let revision = created.get("revision").and_then(Value::as_str).expect("revision").to_owned();

    let patched = router
        .handle(
            request("PATCH", &format!("/api/aiden/v1/workspaces/{created_id}"))
                .header("if-match", &revision)
                .json(&aiden_json::json!({ "confirmedForeground": true, "permission": "full" })),
        )
        .await;
    assert_eq!(patched.status, 200);
    let patched = body(&patched);
    assert_eq!(patched.get("permission").and_then(Value::as_str), Some("full"));
    let updated_revision = patched.get("revision").and_then(Value::as_str).expect("revision").to_owned();

    let deleted = router
        .handle(
            request("DELETE", &format!("/api/aiden/v1/workspaces/{created_id}")).header("if-match", &updated_revision),
        )
        .await;
    assert_eq!(deleted.status, 204);
    let listed = body(&router.handle(request("GET", "/api/aiden/v1/workspaces")).await);
    let ids: Vec<String> = listed
        .get("workspaces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|workspace| workspace.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(ids, vec!["default"]);
    assert_eq!(std::fs::read_to_string(&marker).expect("marker"), "workspace files stay on disk");
    assert_eq!(watched.load(Ordering::SeqCst), 0, "removing a workspace from a paired device closes its watcher");
}

struct CloneWorkspaces {
    calls: Arc<AtomicUsize>,
    entered: Arc<tokio::sync::Notify>,
    /// Clones that saw their request abort.
    stopped: Arc<AtomicUsize>,
}

impl WorkspaceManagementPort for CloneWorkspaces {
    fn create<'a>(
        &'a self,
        _device_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
        aborted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_waiters();
            while !aborted() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            self.stopped.fetch_add(1, Ordering::SeqCst);
            Err(HostError::service(ErrorCode::OperationStale, "cancelled", 409))
        })
    }
    fn update(&self, _workspace_id: &str, _revision: &str, _body: &Value) -> HostResult<Value> {
        Err(HostError::msg("not used"))
    }
    fn remove(&self, _workspace_id: &str, _revision: &str) -> HostResult<()> {
        Ok(())
    }
}

/// ts: project cloning is desktop-only, requires folder browsing, and cancels with its HTTP request
#[tokio::test]
async fn project_cloning_is_desktop_only_requires_folder_browsing_and_cancels_with_its_http_request() {
    let calls = Arc::new(AtomicUsize::new(0));
    let port = Arc::new(CloneWorkspaces {
        calls: Arc::clone(&calls),
        entered: Arc::new(tokio::sync::Notify::new()),
        stopped: Arc::new(AtomicUsize::new(0)),
    });
    let shutdown = CancellationToken::new();
    let clone_body = aiden_json::json!({
        "mode": "clone",
        "selection": format!("sel_{}", "a".repeat(43)),
        "url": "https://example.invalid/widget.git",
        "files": [],
    });
    for (caps, device_type) in [
        (vec![Capability::WorkspaceManage, Capability::WorkspaceBrowse], DeviceType::Iphone),
        (vec![Capability::WorkspaceManage], DeviceType::Mac),
    ] {
        let router = Arc::new(Router::new(deps(devices(caps, device_type), shutdown.clone())).with_extensions(
            RouterExtensions {
                workspaces: Some(port.clone() as Arc<dyn WorkspaceManagementPort>),
                ..RouterExtensions::default()
            },
        ));
        let response = router
            .handle(
                request("POST", "/api/aiden/v1/workspaces")
                    .header("idempotency-key", "clone-http-request-0001")
                    .json(&clone_body),
            )
            .await;
        assert_eq!(response.status, 403);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    let router = Arc::new(
        Router::new(deps(
            devices(vec![Capability::WorkspaceManage, Capability::WorkspaceBrowse], DeviceType::Mac),
            shutdown.clone(),
        ))
        .with_extensions(RouterExtensions {
            workspaces: Some(port.clone() as Arc<dyn WorkspaceManagementPort>),
            ..RouterExtensions::default()
        }),
    );
    let aborted = Arc::new(AtomicBool::new(false));
    let request = request("POST", "/api/aiden/v1/workspaces")
        .header("idempotency-key", "clone-http-request-0002")
        .json(&clone_body)
        .with_aborted({
            let aborted = Arc::clone(&aborted);
            Arc::new(move || aborted.load(Ordering::SeqCst))
        });
    let handle = {
        let router = Arc::clone(&router);
        tokio::spawn(async move { router.handle(request).await })
    };
    let started = port.entered.notified();
    tokio::pin!(started);
    started.await;
    aborted.store(true, Ordering::SeqCst);
    let response = handle.await.expect("joined");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(response.status, 409);

    // Over a real connection, as TS's `fetch` + `controller.abort()`: closing the client socket
    // while the clone runs is the request's `close`, and the clone sees its abort signal.
    use tokio::io::AsyncWriteExt as _;
    let (running, client, _identity) = crate::client::serve_router(Arc::clone(&router)).await;
    let mut stream = client.connect().await;
    let body = aiden_json::to_string(&clone_body);
    let head = format!(
        "POST /api/aiden/v1/workspaces HTTP/1.1\r\nhost: localhost\r\nauthorization: Bearer {}\r\n\
         aiden-protocol-version: 1\r\ncontent-type: application/json\r\n\
         idempotency-key: clone-http-request-0003\r\ncontent-length: {}\r\n\r\n{body}",
        token(),
        body.len(),
    );
    let started = port.entered.notified();
    tokio::pin!(started);
    started.as_mut().enable();
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), started).await.expect("the clone started");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(port.stopped.load(Ordering::SeqCst), 1);
    drop(stream);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while port.stopped.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("closing the socket aborts the clone");
    running.stop(std::time::Duration::from_secs(1)).await;
}

#[allow(dead_code)]
fn unused(_: HashMap<String, String>, _: Arc<dyn Devices>) {}
