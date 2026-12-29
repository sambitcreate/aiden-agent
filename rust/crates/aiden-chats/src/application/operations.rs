//! `main/services/workspace-operation-registry.ts`: every file/Git operation is owned from
//! admission through final cleanup, so an authority mutation can abort and drain the exact
//! in-flight snapshot. [`admit_owned_workspace_operation`] binds an admission to the renderer
//! document that asked for it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

/// `DEFAULT_SETTLEMENT_TIMEOUT_MS`.
pub const DEFAULT_SETTLEMENT_TIMEOUT: Duration = Duration::from_millis(5_000);

/// `"A workspace operation did not stop in time. The workspace was not changed."`
pub const SETTLEMENT_TIMEOUT_MESSAGE: &str =
    "A workspace operation did not stop in time. The workspace was not changed.";

/// `WorkspaceOperationDocumentOwner`: the renderer document an operation belongs to.
pub trait WorkspaceOperationDocumentOwner: Send + Sync {
    /// `isDestroyed()`.
    fn is_destroyed(&self) -> bool;
    /// `onInvalidated(listener)`: the returned closure removes the listener.
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send>;
}

type AbortListener = Box<dyn FnOnce() + Send>;

struct Operation {
    id: u64,
    aborted: AtomicBool,
    next_listener: AtomicU64,
    /// `signal.addEventListener("abort", …, { once: true })` listeners.
    listeners: Mutex<Vec<(u64, AbortListener)>>,
}

impl std::fmt::Debug for Operation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Operation").field("id", &self.id).field("aborted", &self.aborted).finish_non_exhaustive()
    }
}

impl Operation {
    fn new(id: u64) -> Self {
        Self {
            id,
            aborted: AtomicBool::new(false),
            next_listener: AtomicU64::new(0),
            listeners: Mutex::new(Vec::new()),
        }
    }

    /// `controller.abort()`: the first abort runs each listener once, outside every lock.
    fn abort(&self) {
        if self.aborted.swap(true, Ordering::SeqCst) {
            return;
        }
        let listeners = std::mem::take(&mut *self.listeners.lock().unwrap_or_else(PoisonError::into_inner));
        for (_, listener) in listeners {
            listener();
        }
    }

    fn on_abort(&self, listener: AbortListener) -> u64 {
        let id = self.next_listener.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).push((id, listener));
        id
    }

    fn remove_abort_listener(&self, id: u64) {
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).retain(|(listener, _)| *listener != id);
    }
}

/// `WorkspaceOperationRegistry`.
#[derive(Debug, Default)]
pub struct WorkspaceOperationRegistry {
    active: Mutex<HashMap<String, Vec<Arc<Operation>>>>,
    settled: Condvar,
    next: AtomicU64,
}

/// One admitted operation (`WorkspaceOperationAdmission`). Releasing is idempotent; dropping it
/// releases it.
#[derive(Debug)]
pub struct WorkspaceOperationAdmission {
    registry: Arc<WorkspaceOperationRegistry>,
    workspace_id: String,
    operation: Arc<Operation>,
    released: AtomicBool,
}

impl WorkspaceOperationAdmission {
    /// `signal.aborted`.
    pub fn aborted(&self) -> bool {
        self.operation.aborted.load(Ordering::SeqCst)
    }

    /// `cancel()`.
    pub fn cancel(&self) {
        self.operation.abort();
    }

    /// `signal.addEventListener("abort", listener, { once: true })`: runs once when the operation
    /// is aborted (never for an operation that is already aborted). Returns the id
    /// [`Self::remove_abort_listener`] takes.
    pub fn on_abort(&self, listener: impl FnOnce() + Send + 'static) -> u64 {
        self.operation.on_abort(Box::new(listener))
    }

    /// `signal.removeEventListener("abort", listener)`.
    pub fn remove_abort_listener(&self, id: u64) {
        self.operation.remove_abort_listener(id);
    }

    /// `release()`.
    pub fn release(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut active = self.registry.lock();
        if let Some(operations) = active.get_mut(&self.workspace_id) {
            operations.retain(|operation| operation.id != self.operation.id);
            if operations.is_empty() {
                active.remove(&self.workspace_id);
            }
        }
        drop(active);
        self.registry.settled.notify_all();
    }

    fn handle(&self) -> CancelHandle {
        CancelHandle(Arc::clone(&self.operation))
    }
}

impl Drop for WorkspaceOperationAdmission {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Debug, Clone)]
struct CancelHandle(Arc<Operation>);

impl CancelHandle {
    fn cancel(&self) {
        self.0.abort();
    }
}

impl WorkspaceOperationRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Vec<Arc<Operation>>>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `admit(workspaceId)`.
    pub fn admit(self: &Arc<Self>, workspace_id: &str) -> WorkspaceOperationAdmission {
        let operation = Arc::new(Operation::new(self.next.fetch_add(1, Ordering::SeqCst)));
        self.lock().entry(workspace_id.to_owned()).or_default().push(Arc::clone(&operation));
        WorkspaceOperationAdmission {
            registry: Arc::clone(self),
            workspace_id: workspace_id.to_owned(),
            operation,
            released: AtomicBool::new(false),
        }
    }

    /// `cancelAndSettle(workspaceId, { exceptSignal, timeoutMs })`: abort every operation held on
    /// the workspace (except `except`) and wait until each is released.
    pub fn cancel_and_settle(
        &self,
        workspace_id: &str,
        except: Option<&WorkspaceOperationAdmission>,
        timeout: Option<Duration>,
    ) -> Result<(), String> {
        let except_id = except.map(|admission| admission.operation.id);
        let operations: Vec<Arc<Operation>> = self
            .lock()
            .get(workspace_id)
            .into_iter()
            .flatten()
            .filter(|operation| Some(operation.id) != except_id)
            .cloned()
            .collect();
        if operations.is_empty() {
            return Ok(());
        }
        // Abort listeners may release their own operation, so they run without the registry lock.
        for operation in &operations {
            operation.abort();
        }
        let selected: Vec<u64> = operations.iter().map(|operation| operation.id).collect();
        drop(operations);
        let mut active = self.lock();
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + timeout.unwrap_or(DEFAULT_SETTLEMENT_TIMEOUT);
        loop {
            let pending = active
                .get(workspace_id)
                .is_some_and(|operations| operations.iter().any(|operation| selected.contains(&operation.id)));
            if !pending {
                return Ok(());
            }
            let now = clock.monotonic();
            if now >= deadline {
                return Err(SETTLEMENT_TIMEOUT_MESSAGE.to_owned());
            }
            active = self.settled.wait_timeout(active, deadline - now).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// [`admit_owned_workspace_operation`]'s admission: cancelled when its document goes away.
pub struct OwnedWorkspaceOperation {
    admission: WorkspaceOperationAdmission,
    remove_invalidation: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl std::fmt::Debug for OwnedWorkspaceOperation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnedWorkspaceOperation").field("admission", &self.admission).finish_non_exhaustive()
    }
}

impl OwnedWorkspaceOperation {
    /// The admission itself, for [`WorkspaceOperationRegistry::cancel_and_settle`] to leave out.
    pub fn admission(&self) -> &WorkspaceOperationAdmission {
        &self.admission
    }

    /// `signal.aborted`.
    pub fn aborted(&self) -> bool {
        self.admission.aborted()
    }

    /// `cancel()`.
    pub fn cancel(&self) {
        self.admission.cancel();
    }

    /// `signal.addEventListener("abort", listener, { once: true })`.
    pub fn on_abort(&self, listener: impl FnOnce() + Send + 'static) -> u64 {
        self.admission.on_abort(listener)
    }

    /// `signal.removeEventListener("abort", listener)`.
    pub fn remove_abort_listener(&self, id: u64) {
        self.admission.remove_abort_listener(id);
    }

    /// `release()`: removes the invalidation listener, then releases the admission. Idempotent.
    pub fn release(&self) {
        let remove = self.remove_invalidation.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(remove) = remove {
            remove();
        }
        self.admission.release();
    }
}

impl Drop for OwnedWorkspaceOperation {
    fn drop(&mut self) {
        self.release();
    }
}

/// `admitOwnedWorkspaceOperation(registry, owner, workspaceId)`: a navigation, reload, crash or
/// destruction of the owning document aborts the operation even when its window survives.
pub fn admit_owned_workspace_operation(
    registry: &Arc<WorkspaceOperationRegistry>,
    owner: &dyn WorkspaceOperationDocumentOwner,
    workspace_id: &str,
) -> OwnedWorkspaceOperation {
    let admission = registry.admit(workspace_id);
    let handle = admission.handle();
    let remove = owner.on_invalidated(Box::new(move || handle.cancel()));
    if owner.is_destroyed() {
        admission.cancel();
    }
    OwnedWorkspaceOperation { admission, remove_invalidation: Mutex::new(Some(remove)) }
}
