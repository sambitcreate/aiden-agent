//! port-of: main/handlers/peer-project-clone.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_peer::{
    PeerCloneCaller, PeerConnectionState, PeerDocumentOwner, PeerHostView, PeerOperationOutcome,
    PeerProjectCloneHandlers, PeerProjectCloneSource, PeerProjectFile, PeerProjectFileInfo, PeerProjectSource,
};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct FakeOwner {
    key: String,
    destroyed: AtomicBool,
    next_id: AtomicU64,
    listeners: Arc<Mutex<HashMap<u64, Box<dyn FnOnce() + Send + 'static>>>>,
}

impl FakeOwner {
    fn new(key: &str, stale: bool) -> Arc<Self> {
        Arc::new(Self {
            key: key.to_owned(),
            destroyed: AtomicBool::new(stale),
            next_id: AtomicU64::new(1),
            listeners: Arc::new(Mutex::new(HashMap::new())),
        })
    }
    fn as_owner(self: &Arc<Self>) -> Arc<dyn PeerDocumentOwner> {
        Arc::clone(self) as Arc<dyn PeerDocumentOwner>
    }
    fn invalidate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let cbs: Vec<_> = self.listeners.lock().unwrap().drain().map(|(_, cb)| cb).collect();
        for cb in cbs {
            cb();
        }
    }
}

impl PeerDocumentOwner for FakeOwner {
    fn key(&self) -> &str {
        &self.key
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send + 'static>) -> Box<dyn FnOnce() + Send + 'static> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap().insert(id, listener);
        let map = Arc::clone(&self.listeners);
        Box::new(move || {
            map.lock().unwrap().remove(&id);
        })
    }
}

struct StubSource {
    reads: AtomicUsize,
}

#[async_trait]
impl PeerProjectCloneSource for StubSource {
    async fn preview(&self, _: &str) -> Result<PeerProjectSource, String> {
        Ok(PeerProjectSource {
            name: "Widget".to_owned(),
            url: "https://example.invalid/widget.git".to_owned(),
            repository_name: "widget".to_owned(),
            files: vec![PeerProjectFileInfo { name: ".env".to_owned(), bytes: 3 }],
        })
    }
    async fn read(&self, _: &str, selected: &[String]) -> Result<(PeerProjectSource, Vec<PeerProjectFile>), String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let src = PeerProjectSource {
            name: "Widget".to_owned(),
            url: "https://example.invalid/widget.git".to_owned(),
            repository_name: "widget".to_owned(),
            files: Vec::new(),
        };
        let files = selected.iter().map(|n| PeerProjectFile { name: n.clone(), content: "A=1".to_owned() }).collect();
        Ok((src, files))
    }
}

struct StubCaller {
    calls: Mutex<Vec<(String, Value, Option<CancellationToken>)>>,
    gate: Mutex<Option<Arc<Notify>>>,
}

#[async_trait]
impl PeerCloneCaller for StubCaller {
    async fn call(&self, host_id: &str, op: &Value, signal: Option<CancellationToken>) -> PeerOperationOutcome {
        self.calls.lock().unwrap().push((host_id.to_owned(), op.clone(), signal));
        let gate = self.gate.lock().unwrap().clone();
        if let Some(g) = gate {
            g.notified().await;
        }
        PeerOperationOutcome::ok(json!({ "id": "remote", "name": "Widget" }))
    }
}

fn default_host() -> PeerHostView {
    PeerHostView {
        id: "host".to_owned(),
        name: "Studio".to_owned(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: vec!["workspace-clone-v1".to_owned()],
        capabilities: vec!["workspace:manage".to_owned(), "workspace:browse".to_owned()],
        routes: None,
        active_route_kind: None,
        has_suppressed_routes: None,
    }
}

fn base_req(clone_id: &str, files: &[&str]) -> Value {
    json!({
        "cloneId": clone_id,
        "hostId": "host",
        "workspaceId": "project",
        "selection": format!("sel_{}", "s".repeat(43)),
        "files": files,
    })
}

/// ts: project transfer reads no file content by default and only sends selected files through main
#[tokio::test]
async fn project_transfer_reads_no_file_content_by_default_and_only_sends_selected_files_through_main() {
    let source = Arc::new(StubSource { reads: AtomicUsize::new(0) });
    let caller = Arc::new(StubCaller { calls: Mutex::new(Vec::new()), gate: Mutex::new(None) });
    let c_c = Arc::clone(&caller);
    let handlers = PeerProjectCloneHandlers::new(
        Arc::clone(&source) as Arc<dyn PeerProjectCloneSource>,
        Arc::new(|| Box::pin(async { vec![default_host()] })),
        Arc::new(move || Arc::clone(&c_c) as Arc<dyn PeerCloneCaller>),
    );
    let owner = FakeOwner::new("owner", false).as_owner();
    let stale = FakeOwner::new("stale", true).as_owner();

    handlers.preview(Some(&owner), "project").await.unwrap();
    assert_eq!(source.reads.load(Ordering::SeqCst), 0);

    let req1 = base_req("clone-test-001", &[]);
    handlers.clone_project(Some(&owner), &req1).await.unwrap();
    assert_eq!(
        caller.calls.lock().unwrap()[0].1.get("body").unwrap(),
        &json!({ "mode": "clone", "selection": req1.get("selection").unwrap(), "url": "https://example.invalid/widget.git", "files": [] }),
    );

    let req2 = base_req("clone-test-002", &[".env"]);
    handlers.clone_project(Some(&owner), &req2).await.unwrap();
    assert_eq!(
        caller.calls.lock().unwrap()[1].1.get("body").unwrap().get("files").unwrap(),
        &json!([{ "name": ".env", "content": "A=1" }]),
    );

    assert!(handlers.preview(Some(&stale), "project").await.unwrap_err().contains("document changed"));
}

/// ts: only the owning document can cancel its clone, and document invalidation aborts it
#[tokio::test]
async fn only_the_owning_document_can_cancel_its_clone_and_document_invalidation_aborts_it() {
    let source = Arc::new(StubSource { reads: AtomicUsize::new(0) });
    let gate = Arc::new(Notify::new());
    let caller = Arc::new(StubCaller { calls: Mutex::new(Vec::new()), gate: Mutex::new(Some(Arc::clone(&gate))) });
    let c_c = Arc::clone(&caller);
    let handlers = Arc::new(PeerProjectCloneHandlers::new(
        Arc::clone(&source) as Arc<dyn PeerProjectCloneSource>,
        Arc::new(|| Box::pin(async { vec![default_host()] })),
        Arc::new(move || Arc::clone(&c_c) as Arc<dyn PeerCloneCaller>),
    ));
    let owner = FakeOwner::new("owner", false);
    let other = FakeOwner::new("other", false).as_owner();
    let req = base_req("clone-test-001", &[]);

    let h_c = Arc::clone(&handlers);
    let o_c = owner.as_owner();
    let cloning = tokio::spawn(async move { h_c.clone_project(Some(&o_c), &req).await });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(handlers.cancel(Some(&other), "clone-test-001").unwrap(), false);
    assert_eq!(caller.calls.lock().unwrap()[0].2.as_ref().unwrap().is_cancelled(), false);
    owner.invalidate();
    assert_eq!(caller.calls.lock().unwrap()[0].2.as_ref().unwrap().is_cancelled(), true);
    gate.notify_waiters();
    let _ignored = cloning.await.unwrap();
}

/// ts: an unsupported host cannot read selected environment files
#[tokio::test]
async fn an_unsupported_host_cannot_read_selected_environment_files() {
    let source = Arc::new(StubSource { reads: AtomicUsize::new(0) });
    let caller = Arc::new(StubCaller { calls: Mutex::new(Vec::new()), gate: Mutex::new(None) });
    let c_c = Arc::clone(&caller);
    let handlers = PeerProjectCloneHandlers::new(
        Arc::clone(&source) as Arc<dyn PeerProjectCloneSource>,
        Arc::new(|| Box::pin(async { Vec::new() })),
        Arc::new(move || Arc::clone(&c_c) as Arc<dyn PeerCloneCaller>),
    );
    let owner = FakeOwner::new("owner", false).as_owner();
    let err = handlers.clone_project(Some(&owner), &base_req("clone-test-001", &[".env"])).await.unwrap_err();
    assert!(err.contains("Update the paired"), "got: {err}");
    assert_eq!(source.reads.load(Ordering::SeqCst), 0);
    assert_eq!(caller.calls.lock().unwrap().len(), 0);
}

/// ts: Stop during the initial host lookup prevents reading environment contents or starting a clone
#[tokio::test]
async fn stop_during_the_initial_host_lookup_prevents_reading_environment_contents_or_starting_a_clone() {
    let source = Arc::new(StubSource { reads: AtomicUsize::new(0) });
    let caller = Arc::new(StubCaller { calls: Mutex::new(Vec::new()), gate: Mutex::new(None) });
    let gate = Arc::new(Notify::new());
    let g_c = Arc::clone(&gate);
    let c_c = Arc::clone(&caller);
    let handlers = Arc::new(PeerProjectCloneHandlers::new(
        Arc::clone(&source) as Arc<dyn PeerProjectCloneSource>,
        Arc::new(move || {
            let g = Arc::clone(&g_c);
            Box::pin(async move {
                g.notified().await;
                vec![default_host()]
            })
        }),
        Arc::new(move || Arc::clone(&c_c) as Arc<dyn PeerCloneCaller>),
    ));
    let owner = FakeOwner::new("owner", false);
    let h_c = Arc::clone(&handlers);
    let o_c = owner.as_owner();
    let cloning = tokio::spawn(async move { h_c.clone_project(Some(&o_c), &base_req("clone-test-001", &[])).await });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(handlers.cancel(Some(&owner.as_owner()), "clone-test-001").unwrap(), true);
    gate.notify_waiters();
    let err = cloning.await.unwrap().unwrap_err();
    assert!(err.contains("stopped"), "got: {err}");
    assert_eq!(source.reads.load(Ordering::SeqCst), 0);
    assert_eq!(caller.calls.lock().unwrap().len(), 0);
}
