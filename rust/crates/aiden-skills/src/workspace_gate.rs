//! `main/services/workspace-mutation-gate.ts`: the `WorkspaceMutationGate` class only.
//!
//! A workspace mutation (`begin`) refuses new admissions for that workspace and aborts every
//! admission still held, so work prepared against the old workspace (a skill turn resolving its
//! skill) cannot commit across the change. The settlement helpers in the same TS file belong to the
//! workspace CRUD port and are not here.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// `WorkspaceMutationGate`.
#[derive(Debug, Default)]
pub struct WorkspaceMutationGate {
    state: Mutex<GateState>,
    next: AtomicU64,
}

#[derive(Debug, Default)]
struct GateState {
    changing: HashSet<String>,
    admissions: HashMap<String, HashMap<u64, Arc<AtomicBool>>>,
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
    aborted: Arc<AtomicBool>,
    released: AtomicBool,
}

impl WorkspaceAdmission {
    /// `signal.aborted`: a mutation of this workspace began while it was held.
    pub fn aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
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
        for aborted in state.admissions.get(workspace_id).into_iter().flat_map(HashMap::values) {
            aborted.store(true, Ordering::SeqCst);
        }
        drop(state);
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
        let aborted = Arc::new(AtomicBool::new(false));
        state.admissions.entry(workspace_id.to_owned()).or_default().insert(id, Arc::clone(&aborted));
        drop(state);
        Ok(WorkspaceAdmission {
            gate: Arc::clone(self),
            workspace_id: workspace_id.to_owned(),
            id,
            aborted,
            released: AtomicBool::new(false),
        })
    }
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
        let mutation = gate.begin("w").unwrap();
        assert!(held.aborted());
        assert!(!other.aborted());
        assert_eq!(gate.admit("w").unwrap_err(), WorkspaceGateRefusal(WORKSPACE_CHANGING));
        assert_eq!(gate.begin("w").unwrap_err(), WorkspaceGateRefusal(WORKSPACE_ALREADY_CHANGING));
        assert!(gate.is_changing(Some("w")));
        mutation.end();
        assert!(!gate.is_changing(Some("w")));
        assert!(!gate.admit("w").unwrap().aborted());
    }
}
