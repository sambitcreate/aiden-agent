//! `main/services/workspace-mutation-gate.ts`.
//!
//! A workspace mutation (`begin`) refuses new admissions for that workspace and aborts every
//! admission still held, so work prepared against the old workspace (a skill turn resolving its
//! skill) cannot commit across the change. [`cancel_workspace_generations_and_settle`] stops and
//! drains the replies that could cross the change; it blocks its caller, as the workspace service
//! that calls it does.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

/// `WorkspaceMutationGate`.
#[derive(Debug, Default)]
pub struct WorkspaceMutationGate {
    state: Mutex<GateState>,
    next: AtomicU64,
}

#[derive(Debug, Default)]
struct GateState {
    changing: HashSet<String>,
    admissions: HashMap<String, HashMap<u64, Arc<Abort>>>,
}

/// `signal` of one admission.
#[derive(Default)]
struct Abort {
    aborted: AtomicBool,
    listeners: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

impl Abort {
    fn listeners(&self) -> std::sync::MutexGuard<'_, Vec<Box<dyn FnOnce() + Send>>> {
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn abort(&self) {
        let listeners = {
            let mut listeners = self.listeners();
            self.aborted.store(true, Ordering::SeqCst);
            std::mem::take(&mut *listeners)
        };
        for listener in listeners {
            listener();
        }
    }
}

impl std::fmt::Debug for Abort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Abort").field("aborted", &self.aborted).finish_non_exhaustive()
    }
}

/// `"The workspace is already changing."`
pub const WORKSPACE_ALREADY_CHANGING: &str = "The workspace is already changing.";
/// `"The workspace is changing. Try again in a moment."`
pub const WORKSPACE_CHANGING: &str = "The workspace is changing. Try again in a moment.";

/// A refused `begin` or `admit`, with TS's message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct WorkspaceGateRefusal(pub &'static str);

/// The end of a mutation (`begin`'s returned function). Idempotent; dropping it ends the mutation.
#[derive(Debug)]
pub struct WorkspaceMutation {
    gate: Arc<WorkspaceMutationGate>,
    workspace_id: String,
    ended: AtomicBool,
}

impl WorkspaceMutation {
    /// End the mutation (`endMutation()`).
    pub fn end(&self) {
        if self.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        self.gate.lock().changing.remove(&self.workspace_id);
    }
}

impl Drop for WorkspaceMutation {
    fn drop(&mut self) {
        self.end();
    }
}

/// One held admission (`{ signal, release }`). Releasing is idempotent; dropping releases it.
#[derive(Debug)]
pub struct WorkspaceAdmission {
    gate: Arc<WorkspaceMutationGate>,
    workspace_id: String,
    id: u64,
    signal: Arc<Abort>,
    released: AtomicBool,
}

impl WorkspaceAdmission {
    /// `signal.aborted`: a mutation of this workspace began while it was held.
    pub fn aborted(&self) -> bool {
        self.signal.aborted.load(Ordering::SeqCst)
    }

    /// `signal.addEventListener('abort', listener)`: runs at once when it was aborted already, else on
    /// the thread that begins the mutation.
    pub fn on_abort(&self, listener: impl FnOnce() + Send + 'static) {
        let mut listeners = self.signal.listeners();
        if self.aborted() {
            drop(listeners);
            listener();
        } else {
            listeners.push(Box::new(listener));
        }
    }

    /// `release()`.
    pub fn release(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut state = self.gate.lock();
        if let Some(admissions) = state.admissions.get_mut(&self.workspace_id) {
            admissions.remove(&self.id);
            if admissions.is_empty() {
                state.admissions.remove(&self.workspace_id);
            }
        }
    }
}

impl Drop for WorkspaceAdmission {
    fn drop(&mut self) {
        self.release();
    }
}

impl WorkspaceMutationGate {
    /// A gate with nothing changing.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `isChanging(workspaceId)`.
    pub fn is_changing(&self, workspace_id: Option<&str>) -> bool {
        workspace_id.is_some_and(|id| self.lock().changing.contains(id))
    }

    /// `begin(workspaceId)`: refuse new admissions and abort the held ones.
    pub fn begin(self: &Arc<Self>, workspace_id: &str) -> Result<WorkspaceMutation, WorkspaceGateRefusal> {
        let mut state = self.lock();
        if !state.changing.insert(workspace_id.to_owned()) {
            return Err(WorkspaceGateRefusal(WORKSPACE_ALREADY_CHANGING));
        }
        let held: Vec<_> = state.admissions.get(workspace_id).into_iter().flat_map(HashMap::values).cloned().collect();
        drop(state);
        for signal in held {
            signal.abort();
        }
        Ok(WorkspaceMutation {
            gate: Arc::clone(self),
            workspace_id: workspace_id.to_owned(),
            ended: AtomicBool::new(false),
        })
    }

    /// `admit(workspaceId)`: refused while the workspace is changing.
    pub fn admit(self: &Arc<Self>, workspace_id: &str) -> Result<WorkspaceAdmission, WorkspaceGateRefusal> {
        let mut state = self.lock();
        if state.changing.contains(workspace_id) {
            return Err(WorkspaceGateRefusal(WORKSPACE_CHANGING));
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let signal = Arc::new(Abort::default());
        state.admissions.entry(workspace_id.to_owned()).or_default().insert(id, Arc::clone(&signal));
        drop(state);
        Ok(WorkspaceAdmission {
            gate: Arc::clone(self),
            workspace_id: workspace_id.to_owned(),
            id,
            signal,
            released: AtomicBool::new(false),
        })
    }
}

/// Why a commit prepared before a mutation began did not run.
pub const WORKSPACE_CHANGED_DURING_PREPARATION: &str = "The workspace is changing.";

/// `commitWithWorkspaceMutationAdmission(gate, workspaceId, prepare)`: prepare while holding the
/// admission, then commit only if no mutation began meanwhile.
pub async fn commit_with_workspace_mutation_admission<T, C: FnOnce() -> T>(
    gate: &Arc<WorkspaceMutationGate>,
    workspace_id: &str,
    prepare: impl AsyncFnOnce(&WorkspaceAdmission) -> Result<C, String>,
) -> Result<T, String> {
    let admission = gate.admit(workspace_id).map_err(|refusal| refusal.to_string())?;
    let commit = prepare(&admission).await?;
    if admission.aborted() { Err(WORKSPACE_CHANGED_DURING_PREPARATION.to_owned()) } else { Ok(commit()) }
}

const SETTLEMENT_POLL: Duration = Duration::from_millis(25);

/// `waitForWorkspaceGenerationSettlement`: blocks until `is_busy` is false, or fails with
/// `timeout_message`.
pub fn wait_for_workspace_generation_settlement(
    is_busy: &dyn Fn() -> bool,
    timeout_message: &str,
    timeout: Duration,
) -> Result<(), String> {
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + timeout;
    let (lock, pause) = (Mutex::new(()), Condvar::new());
    while is_busy() {
        let remaining = deadline.saturating_sub(clock.monotonic());
        if remaining.is_zero() {
            return Err(timeout_message.to_owned());
        }
        let held = lock.lock().unwrap_or_else(PoisonError::into_inner);
        drop(pause.wait_timeout(held, SETTLEMENT_POLL.min(remaining)));
    }
    Ok(())
}

/// A reply being prepared or running. The workspace is `None` until its chat was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceGeneration {
    pub id: String,
    pub workspace_id: Option<String>,
}

/// `generationCouldBelongToWorkspace`: without an authoritative workspace it could belong to any,
/// so it matches every mutation.
pub fn generation_could_belong_to_workspace(generation: &WorkspaceGeneration, workspace_id: &str) -> bool {
    generation.workspace_id.as_deref().is_none_or(|id| id == workspace_id)
}

/// What [`cancel_workspace_generations_and_settle`] stops.
pub trait WorkspaceGenerations {
    /// Every reply being prepared or running, in every workspace.
    fn generations(&self) -> Vec<WorkspaceGeneration>;
    fn cancel(&self, generation_id: &str);
    /// Stops the workspace's subagents.
    fn abort_children(&self, _workspace_id: &str) {}
    fn has_children(&self, _workspace_id: &str) -> bool {
        false
    }
}

/// `cancelWorkspaceGenerationsAndSettle`: cancel and drain every reply that could cross a workspace
/// mutation.
pub fn cancel_workspace_generations_and_settle(
    generations: &dyn WorkspaceGenerations,
    workspace_id: &str,
    timeout_message: &str,
    timeout: Duration,
) -> Result<(), String> {
    for generation in generations.generations() {
        if generation_could_belong_to_workspace(&generation, workspace_id) {
            generations.cancel(&generation.id);
        }
    }
    generations.abort_children(workspace_id);
    let busy = || {
        generations.generations().iter().any(|entry| generation_could_belong_to_workspace(entry, workspace_id))
            || generations.has_children(workspace_id)
    };
    wait_for_workspace_generation_settlement(&busy, timeout_message, timeout)
}

/// `workspaceMutationGate`: the process-wide gate every host shares.
pub fn workspace_mutation_gate() -> Arc<WorkspaceMutationGate> {
    static GATE: OnceLock<Arc<WorkspaceMutationGate>> = OnceLock::new();
    Arc::clone(GATE.get_or_init(|| Arc::new(WorkspaceMutationGate::new())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_aborts_held_admissions_and_refuses_new_ones_until_it_ends() {
        let gate = Arc::new(WorkspaceMutationGate::new());
        let held = gate.admit("w").unwrap();
        let other = gate.admit("x").unwrap();
        let told = Arc::new(AtomicU64::new(0));
        let listener = |told: &Arc<AtomicU64>| {
            let told = Arc::clone(told);
            move || {
                told.fetch_add(1, Ordering::SeqCst);
            }
        };
        held.on_abort(listener(&told));
        other.on_abort(listener(&told));
        let mutation = gate.begin("w").unwrap();
        assert!(held.aborted());
        assert_eq!(told.load(Ordering::SeqCst), 1, "only the held one of this workspace is told");
        held.on_abort(listener(&told));
        assert_eq!(told.load(Ordering::SeqCst), 2, "at once, because it is over already");
        assert!(!other.aborted());
        assert_eq!(gate.admit("w").unwrap_err(), WorkspaceGateRefusal(WORKSPACE_CHANGING));
        assert_eq!(gate.begin("w").unwrap_err(), WorkspaceGateRefusal(WORKSPACE_ALREADY_CHANGING));
        assert!(gate.is_changing(Some("w")));
        mutation.end();
        assert!(!gate.is_changing(Some("w")));
        assert!(!gate.admit("w").unwrap().aborted());
    }
}
