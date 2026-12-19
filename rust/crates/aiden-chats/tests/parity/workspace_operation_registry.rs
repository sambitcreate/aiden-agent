//! port-of: main/services/workspace-operation-registry.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_chats::application::operations::{
    WorkspaceOperationDocumentOwner, WorkspaceOperationRegistry, admit_owned_workspace_operation,
};

/// Drains "workspace-1" on its own thread; the channel hears when it settled.
fn draining(registry: &Arc<WorkspaceOperationRegistry>) -> mpsc::Receiver<Result<(), String>> {
    let (settled, draining) = mpsc::channel();
    let registry = Arc::clone(registry);
    std::thread::spawn(move || settled.send(registry.cancel_and_settle("workspace-1", None, None)));
    draining
}

/// ts: workspace authority changes abort and drain the complete admitted operation
#[test]
fn workspace_authority_changes_abort_and_drain_the_complete_admitted_operation() {
    let registry = Arc::new(WorkspaceOperationRegistry::new());
    let operation = registry.admit("workspace-1");
    let (aborted, was_aborted) = mpsc::channel();
    operation.on_abort(move || aborted.send(()).unwrap());
    let draining = draining(&registry);
    was_aborted.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(operation.aborted());
    assert!(draining.recv_timeout(Duration::from_millis(50)).is_err(), "not settled while the operation runs");
    operation.release();
    assert_eq!(draining.recv_timeout(Duration::from_secs(5)), Ok(Ok(())));
}

/// ts: managed deletion drains sibling operations without waiting on itself
#[test]
fn managed_deletion_drains_sibling_operations_without_waiting_on_itself() {
    let registry = Arc::new(WorkspaceOperationRegistry::new());
    let deletion = registry.admit("workspace-1");
    let sibling = Arc::new(registry.admit("workspace-1"));
    let releases = Arc::downgrade(&sibling);
    sibling.on_abort(move || {
        if let Some(sibling) = releases.upgrade() {
            sibling.release();
        }
    });
    assert_eq!(registry.cancel_and_settle("workspace-1", Some(&deletion), None), Ok(()));
    assert!(!deletion.aborted());
    assert!(sibling.aborted());
    deletion.release();
}

/// ts: a non-cooperative operation fails closed before workspace authority changes
#[test]
fn a_non_cooperative_operation_fails_closed_before_workspace_authority_changes() {
    let registry = Arc::new(WorkspaceOperationRegistry::new());
    let operation = registry.admit("workspace-1");
    let error = registry.cancel_and_settle("workspace-1", None, Some(Duration::from_millis(5))).unwrap_err();
    assert!(error.contains("workspace was not changed"), "{error}");
    operation.release();
}

type Listener = Box<dyn Fn() + Send + Sync>;

/// A document whose invalidation the test fires.
#[derive(Default)]
struct Document {
    invalidated: AtomicBool,
    listener: Arc<Mutex<Option<Listener>>>,
    listener_removed: Arc<AtomicBool>,
}

impl WorkspaceOperationDocumentOwner for Document {
    fn is_destroyed(&self) -> bool {
        self.invalidated.load(Ordering::SeqCst)
    }

    fn on_invalidated(&self, listener: Listener) -> Box<dyn FnOnce() + Send> {
        *self.listener.lock().unwrap() = Some(listener);
        let (slot, removed) = (Arc::clone(&self.listener), Arc::clone(&self.listener_removed));
        Box::new(move || {
            slot.lock().unwrap().take();
            removed.store(true, Ordering::SeqCst);
        })
    }
}

/// ts: renderer document invalidation aborts and drains its admitted workspace capability
#[test]
fn renderer_document_invalidation_aborts_and_drains_its_admitted_workspace_capability() {
    let registry = Arc::new(WorkspaceOperationRegistry::new());
    let document = Document::default();
    let operation = admit_owned_workspace_operation(&registry, &document, "workspace-1");
    assert!(!operation.aborted());

    document.invalidated.store(true, Ordering::SeqCst);
    if let Some(listener) = document.listener.lock().unwrap().as_ref() {
        listener();
    }
    assert!(operation.aborted());

    let draining = draining(&registry);
    operation.release();
    assert_eq!(draining.recv_timeout(Duration::from_secs(5)), Ok(Ok(())));
    assert!(document.listener_removed.load(Ordering::SeqCst));
}

/// Already gone when the operation is admitted, and says so from inside the registration.
struct InvalidDocument;

impl WorkspaceOperationDocumentOwner for InvalidDocument {
    fn is_destroyed(&self) -> bool {
        true
    }

    fn on_invalidated(&self, listener: Listener) -> Box<dyn FnOnce() + Send> {
        listener();
        Box::new(|| {})
    }
}

/// ts: an already-invalid renderer document never receives live workspace authority
#[test]
fn an_already_invalid_renderer_document_never_receives_live_workspace_authority() {
    let registry = Arc::new(WorkspaceOperationRegistry::new());
    let operation = admit_owned_workspace_operation(&registry, &InvalidDocument, "workspace-1");
    assert!(operation.aborted());
    operation.release();
    assert_eq!(registry.cancel_and_settle("workspace-1", None, None), Ok(()));
}
