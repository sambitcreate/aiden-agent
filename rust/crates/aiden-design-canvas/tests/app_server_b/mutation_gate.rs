//! A workspace mutation gate for these tests, over [`AppMutationGate`]. The app passes its own.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::app_server_b::launch_support::{AppMutationGate, CancelToken, GateAdmission};

struct GateState {
    changing: HashSet<String>,
    admissions: HashMap<String, Vec<(u64, CancelToken)>>,
    next_id: u64,
}

/// Coordinates workspace folder/permission mutations with in-flight design app starts/scaffolds.
#[derive(Clone)]
pub struct WorkspaceMutationGate {
    state: Arc<Mutex<GateState>>,
}

impl Default for WorkspaceMutationGate {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceMutationGate {
    /// Creates a new mutation gate.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(GateState { changing: HashSet::new(), admissions: HashMap::new(), next_id: 1 })),
        }
    }

    /// Begins a workspace mutation, aborting all active admissions for `workspace_id`.
    pub fn begin(&self, workspace_id: &str) -> Result<Box<dyn FnOnce() + Send>, String> {
        let tokens = {
            let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.changing.contains(workspace_id) {
                return Err("The workspace is already changing.".to_owned());
            }
            guard.changing.insert(workspace_id.to_owned());
            guard
                .admissions
                .get(workspace_id)
                .map(|list| list.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        for token in tokens {
            token.abort(Some("The workspace is changing."));
        }
        let state = Arc::clone(&self.state);
        let ws = workspace_id.to_owned();
        Ok(Box::new(move || {
            state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).changing.remove(&ws);
        }))
    }
}

impl AppMutationGate for WorkspaceMutationGate {
    fn admit(&self, workspace_id: &str) -> Result<GateAdmission, String> {
        let (id, signal) = {
            let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.changing.contains(workspace_id) {
                return Err("The workspace is changing. Try again in a moment.".to_owned());
            }
            let id = guard.next_id;
            guard.next_id = guard.next_id.saturating_add(1);
            let signal = CancelToken::new();
            guard.admissions.entry(workspace_id.to_owned()).or_default().push((id, signal.clone()));
            (id, signal)
        };
        let state = Arc::clone(&self.state);
        let ws = workspace_id.to_owned();
        let release = Box::new(move || {
            let mut guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(list) = guard.admissions.get_mut(&ws) {
                list.retain(|(existing, _)| *existing != id);
                if list.is_empty() {
                    guard.admissions.remove(&ws);
                }
            }
        });
        Ok(GateAdmission::new(signal, release))
    }
}
