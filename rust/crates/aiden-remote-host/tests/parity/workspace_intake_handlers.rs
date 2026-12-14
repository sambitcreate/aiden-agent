//! port-of: main/handlers/workspace-intake.test.ts

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspace_intake::{
    AssertFolderCurrentFn, GitCloneOutcome, GitCloneProgress, GitCloneRequest, GitCloneRunnerFn, WorkspaceClonePreview,
    WorkspaceCloneProgress, WorkspaceCloneResult, WorkspaceIntakeDeps, WorkspaceIntakeHandlers, WorkspaceIntakeOwner,
    WorkspaceIntakeService, WorkspaceIntakeStore, WorkspaceOpenResult, WorkspacePathInspection,
};

struct FakeDocument {
    key: String,
    received: Mutex<Vec<WorkspaceCloneProgress>>,
    destroyed: AtomicBool,
    listeners: Mutex<Vec<(usize, Option<Box<dyn FnOnce() + Send>>)>>,
    next_listener_id: AtomicUsize,
}

impl FakeDocument {
    fn new(key: &str) -> Arc<Self> {
        Arc::new(Self {
            key: key.to_owned(),
            received: Mutex::default(),
            destroyed: AtomicBool::new(false),
            listeners: Mutex::default(),
            next_listener_id: AtomicUsize::new(1),
        })
    }

    fn navigate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let callbacks: Vec<Box<dyn FnOnce() + Send>> = {
            let mut guard = self.listeners.lock().unwrap();
            guard.drain(..).filter_map(|(_, cb)| cb).collect()
        };
        for cb in callbacks {
            cb();
        }
    }

    fn received(&self) -> Vec<WorkspaceCloneProgress> {
        self.received.lock().unwrap().clone()
    }
}

impl WorkspaceIntakeOwner for FakeDocument {
    fn key(&self) -> &str {
        &self.key
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        let id = self.next_listener_id.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap().push((id, Some(listener)));
        // Detach is a no-op if already drained; fine for the test fixture.
        let _ = id;
        Box::new(|| {})
    }

    fn send_progress(&self, payload: WorkspaceCloneProgress) {
        self.received.lock().unwrap().push(payload);
    }
}

struct MemoryStore {
    workspaces: Arc<Mutex<Vec<Object>>>,
    next_id: AtomicUsize,
}

impl MemoryStore {
    fn new() -> Self {
        Self { workspaces: Arc::default(), next_id: AtomicUsize::new(0) }
    }
}

impl WorkspaceIntakeStore for MemoryStore {
    fn list_workspaces(&self) -> BoxFut<'_, Result<Vec<Object>, String>> {
        let list = self.workspaces.lock().unwrap().clone();
        Box::pin(async move { Ok(list) })
    }

    fn get_workspace(&self, id: &str) -> BoxFut<'_, Result<Option<Object>, String>> {
        let found =
            self.workspaces.lock().unwrap().iter().find(|w| w.get("id").and_then(Value::as_str) == Some(id)).cloned();
        Box::pin(async move { Ok(found) })
    }

    fn create_from_folder(
        &self,
        folder_path: &str,
        _assert_current: Option<AssertFolderCurrentFn>,
    ) -> BoxFut<'_, Result<Object, String>> {
        let folder = folder_path.to_owned();
        let ws_arc = Arc::clone(&self.workspaces);
        let id_num = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            let canonical = std::fs::canonicalize(&folder).map_err(|e| e.to_string())?;
            let canonical_str = canonical.to_string_lossy().into_owned();
            let name = canonical.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let mut obj = Object::new();
            obj.insert("id", format!("w-{id_num}").into());
            obj.insert("name", name.into());
            obj.insert("folderPath", canonical_str.into());
            ws_arc.lock().unwrap().push(obj.clone());
            Ok(obj)
        })
    }
}

struct ControllableClone {
    started: Arc<Mutex<Vec<PathBuf>>>,
    release_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
    runner: GitCloneRunnerFn,
}

impl ControllableClone {
    fn new() -> Self {
        let started: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
        let release_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = Arc::default();
        let started_c = Arc::clone(&started);
        let release_c = Arc::clone(&release_tx);
        let runner: GitCloneRunnerFn = Arc::new(move |req: GitCloneRequest| {
            let started = Arc::clone(&started_c);
            let release_slot = Arc::clone(&release_c);
            Box::pin(async move {
                started.lock().unwrap().push(req.destination.clone());
                (req.on_progress)(GitCloneProgress { phase: "Receiving objects".to_owned(), percent: Some(40) });
                let (tx, mut rx) = tokio::sync::oneshot::channel();
                *release_slot.lock().unwrap() = Some(tx);
                loop {
                    if req.signal.is_aborted() {
                        return GitCloneOutcome::Err {
                            reason: aiden_remote_host::workspace_intake::GitCloneErrorReason::Cancelled,
                            stderr_tail: String::new(),
                        };
                    }
                    match rx.try_recv() {
                        Ok(()) => break,
                        Err(tokio::sync::oneshot::error::TryRecvError::Closed) => break,
                        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                        }
                    }
                }
                let _ = std::fs::create_dir_all(req.destination.join(".git"));
                GitCloneOutcome::Ok
            })
        });
        Self { started, release_tx, runner }
    }

    fn release(&self) {
        if let Some(tx) = self.release_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    workspaces: Arc<Mutex<Vec<Object>>>,
    clone: ControllableClone,
    handlers: Arc<WorkspaceIntakeHandlers>,
    changed: Arc<AtomicUsize>,
}

fn setup() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let store = Arc::new(MemoryStore::new());
    let workspaces = Arc::clone(&store.workspaces);
    let clone = ControllableClone::new();
    let service = Arc::new(WorkspaceIntakeService::new(WorkspaceIntakeDeps::with_defaults(
        root.clone(),
        store,
        Arc::clone(&clone.runner),
    )));
    let changed = Arc::new(AtomicUsize::new(0));
    let changed_c = Arc::clone(&changed);
    let handlers = Arc::new(WorkspaceIntakeHandlers::new(
        service,
        Arc::new(move || {
            changed_c.fetch_add(1, Ordering::SeqCst);
        }),
    ));
    Fixture { _dir: dir, root, workspaces, clone, handlers, changed }
}

async fn eventually(mut check: impl FnMut() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(check(), "condition never became true");
}

/// ts: path IPC inspects read-only and opens with validated options
#[tokio::test]
async fn path_ipc_inspects_read_only_and_opens_with_validated_options() {
    let f = setup();
    let doc_concrete = FakeDocument::new("window-1");
    let doc: Arc<dyn WorkspaceIntakeOwner> = doc_concrete.clone();
    let target = f.root.join("new-app");
    let target_str = target.to_string_lossy().into_owned();

    assert_eq!(
        f.handlers.inspect_path(Some(&doc), Some(&target_str), None).await.unwrap(),
        WorkspacePathInspection::Creatable { path: target_str.clone() }
    );
    let bad_rel = f.handlers.inspect_path(Some(&doc), Some(&target_str), Some(&Value::from(42.0))).await.unwrap_err();
    assert!(bad_rel.contains("relativeToWorkspaceId"), "{bad_rel}");
    let no_doc = f.handlers.inspect_path(None, Some(&target_str), None).await.unwrap_err();
    assert!(no_doc.contains("active renderer document"), "{no_doc}");
    let bad_create =
        f.handlers.open_path(Some(&doc), Some(&target_str), Some(&json!({"create": "yes"}))).await.unwrap_err();
    assert!(bad_create.contains("boolean \"create\""), "{bad_create}");
    let bad_opts = f.handlers.open_path(Some(&doc), Some(&target_str), Some(&Value::from("create"))).await.unwrap_err();
    assert!(bad_opts.contains("object"), "{bad_opts}");

    let missing = f.handlers.open_path(Some(&doc), Some(&target_str), Some(&json!({"create": false}))).await.unwrap();
    assert_eq!(
        missing,
        WorkspaceOpenResult::Err { code: "missing".to_owned(), reason: "That folder doesn't exist yet.".to_owned() }
    );
    assert_eq!(f.changed.load(Ordering::SeqCst), 0);

    let created = f.handlers.open_path(Some(&doc), Some(&target_str), Some(&json!({"create": true}))).await.unwrap();
    let WorkspaceOpenResult::Ok { workspace, .. } = created else {
        panic!("expected Ok, got {created:?}");
    };
    assert_eq!(workspace.get("folderPath").and_then(Value::as_str), Some(target_str.as_str()));
    assert_eq!(f.changed.load(Ordering::SeqCst), 1, "a new workspace is announced");
    let ws_id = workspace.get("id").and_then(Value::as_str).unwrap().to_owned();

    assert_eq!(
        f.handlers.inspect_path(Some(&doc), Some("."), Some(&Value::from(ws_id.as_str()))).await.unwrap(),
        WorkspacePathInspection::ExistingWorkspace { workspace_id: ws_id.clone(), path: target_str.clone() }
    );
    let reopened = f
        .handlers
        .open_path(Some(&doc), Some("."), Some(&json!({"create": false, "relativeToWorkspaceId": ws_id})))
        .await
        .unwrap();
    let WorkspaceOpenResult::Ok { existing, .. } = reopened else {
        panic!("expected Ok, got {reopened:?}");
    };
    assert!(existing);
    assert_eq!(f.changed.load(Ordering::SeqCst), 1, "re-selecting an existing workspace is not a change");
    assert_eq!(f.workspaces.lock().unwrap().len(), 1);
}

/// ts: clone IPC routes progress to its document and registers the result
#[tokio::test]
async fn clone_ipc_routes_progress_to_its_document_and_registers_the_result() {
    let f = setup();
    let doc_c = FakeDocument::new("window-1");
    let other_c = FakeDocument::new("window-2");
    let doc: Arc<dyn WorkspaceIntakeOwner> = doc_c.clone();
    let other: Arc<dyn WorkspaceIntakeOwner> = other_c.clone();

    assert_eq!(
        f.handlers.clone_preview(Some(&doc), Some("acme/widget")).await.unwrap(),
        WorkspaceClonePreview::Ok {
            url: "https://github.com/acme/widget.git".to_owned(),
            repo_name: "widget".to_owned(),
            destination: f.root.join("widget").to_string_lossy().into_owned(),
        }
    );
    let bad_id =
        f.handlers.clone_workspace(Some(&doc), &json!({"cloneId": "bad id", "url": "acme/widget"})).await.unwrap_err();
    assert!(bad_id.contains("clone identifier"), "{bad_id}");

    let h1 = Arc::clone(&f.handlers);
    let doc1 = Arc::clone(&doc);
    let running = tokio::spawn(async move {
        h1.clone_workspace(Some(&doc1), &json!({"cloneId": "clone-0001", "url": "acme/widget"})).await
    });
    eventually(|| f.clone.started.lock().unwrap().len() == 1).await;

    let dup = f
        .handlers
        .clone_workspace(Some(&doc), &json!({"cloneId": "clone-0001", "url": "acme/other"}))
        .await
        .unwrap_err();
    assert!(dup.contains("already running"), "{dup}");
    assert!(!f.handlers.clone_cancel(Some(&other), Some("clone-0001")).unwrap(), "another document cannot cancel");

    f.clone.release();
    let result = running.await.unwrap().unwrap();
    let WorkspaceCloneResult::Ok { destination, .. } = result else {
        panic!("expected Ok, got {result:?}");
    };
    let expected_dest = f.root.join("widget").to_string_lossy().into_owned();
    assert_eq!(destination, expected_dest);
    assert_eq!(
        doc_c.received(),
        vec![WorkspaceCloneProgress {
            clone_id: "clone-0001".to_owned(),
            phase: "Receiving objects".to_owned(),
            percent: Some(40),
        }]
    );
    assert!(other_c.received().is_empty());
    assert_eq!(f.changed.load(Ordering::SeqCst), 1);
    let paths: Vec<String> = f
        .workspaces
        .lock()
        .unwrap()
        .iter()
        .filter_map(|w| w.get("folderPath").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(paths, vec![expected_dest]);
    assert!(!f.handlers.clone_cancel(Some(&doc), Some("clone-0001")).unwrap(), "finished clones are gone");
}

/// ts: clone IPC cancels on request and when its document goes away
#[tokio::test]
async fn clone_ipc_cancels_on_request_and_when_its_document_goes_away() {
    let f = setup();
    let doc_c = FakeDocument::new("window-1");
    let doc: Arc<dyn WorkspaceIntakeOwner> = doc_c.clone();

    let h1 = Arc::clone(&f.handlers);
    let doc1 = Arc::clone(&doc);
    let cancelled = tokio::spawn(async move {
        h1.clone_workspace(Some(&doc1), &json!({"cloneId": "clone-0002", "url": "acme/widget"})).await
    });
    eventually(|| f.clone.started.lock().unwrap().len() == 1).await;
    assert!(f.handlers.clone_cancel(Some(&doc), Some("clone-0002")).unwrap());
    let res1 = cancelled.await.unwrap().unwrap();
    assert_eq!(
        res1,
        WorkspaceCloneResult::Err {
            code: "cancelled".to_owned(),
            reason: "Clone cancelled.".to_owned(),
            detail: None,
            destination: None,
        }
    );

    let h2 = Arc::clone(&f.handlers);
    let doc2 = Arc::clone(&doc);
    let reloaded = tokio::spawn(async move {
        h2.clone_workspace(Some(&doc2), &json!({"cloneId": "clone-0003", "url": "acme/gadget"})).await
    });
    eventually(|| f.clone.started.lock().unwrap().len() == 2).await;
    doc_c.navigate();
    let res2 = reloaded.await.unwrap().unwrap();
    assert_eq!(
        res2,
        WorkspaceCloneResult::Err {
            code: "cancelled".to_owned(),
            reason: "Clone cancelled.".to_owned(),
            detail: None,
            destination: None,
        }
    );
    assert_eq!(f.changed.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read_dir(&f.root).unwrap().count(), 0, "cancelled clones leave nothing behind");
    let after_nav = f.handlers.clone_cancel(Some(&doc), Some("clone-0003")).unwrap_err();
    assert!(after_nav.contains("document changed"), "{after_nav}");
}
