//! `main/services/mcp-oauth-operation.ts`: OAuth generations per server, so credential cleanup
//! can permanently supersede a stale writer, concurrent sign-ins for one server share a generation
//! until the first of them commits, and a cancelled sign-in frees its server at once.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::signal::{AbortReason, AbortSignal};
use crate::urls::McpOAuthLoopbackHost;

/// A snapshot of a server's OAuth generation (a background writer's fence).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthGeneration {
    /// The server.
    pub server_id: String,
    /// The generation the snapshot was taken in.
    pub generation: i64,
}

/// One interactive authorization: its generation and its cancellation signal.
#[derive(Debug, Clone)]
pub struct McpOAuthOperation {
    /// The server.
    pub server_id: String,
    /// The generation this sign-in owns.
    pub generation: i64,
    /// Aborted when the sign-in is superseded or cancelled.
    pub signal: AbortSignal,
}

#[derive(Debug, Default)]
struct GateState {
    /// The signals of each server's running sign-ins; an entry is never empty.
    interactive: HashMap<String, Vec<AbortSignal>>,
    generations: HashMap<String, i64>,
    suspended: HashMap<String, usize>,
    loopback_hosts: HashMap<String, McpOAuthLoopbackHost>,
}

impl GateState {
    fn generation(&self, server_id: &str) -> i64 {
        self.generations.get(server_id).copied().unwrap_or(0)
    }

    /// End every running sign-in of a server and start a new generation. The caller aborts the
    /// returned signals once the gate is unlocked: an abort closes the sign-in's listener.
    fn supersede(&mut self, server_id: &str) -> Vec<AbortSignal> {
        let generation = self.generation(server_id) + 1;
        self.generations.insert(server_id.to_owned(), generation);
        self.interactive.remove(server_id).unwrap_or_default()
    }

    fn is_active(&self, operation: &McpOAuthOperation) -> bool {
        self.interactive
            .get(&operation.server_id)
            .is_some_and(|active| active.iter().any(|signal| signal.same(&operation.signal)))
    }
}

/// `McpOAuthOperationGate`.
#[derive(Debug, Default)]
pub struct McpOAuthOperationGate {
    state: Mutex<GateState>,
}

/// The error every refused mutation reports.
pub const MUTATION_IN_PROGRESS: &str = "MCP authorization is in progress. Try the request again after sign-in.";
/// The error `begin` reports while cleanup holds the server.
pub const SUSPENDED: &str = "MCP credentials are being updated. Try again in a moment.";

impl McpOAuthOperationGate {
    /// A gate with no operations.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `snapshot`: the server's current generation.
    pub fn snapshot(&self, server_id: &str) -> McpOAuthGeneration {
        McpOAuthGeneration { server_id: server_id.to_owned(), generation: self.lock().generation(server_id) }
    }

    /// `begin`: start an interactive authorization. One that joins a running sign-in for the same
    /// server shares its generation; the first to [claim the commit](Self::claim_commit) wins.
    pub fn begin(&self, server_id: &str) -> Result<McpOAuthOperation, String> {
        let mut state = self.lock();
        if state.suspended.get(server_id).is_some_and(|count| *count > 0) {
            return Err(SUSPENDED.to_owned());
        }
        if !state.interactive.contains_key(server_id) {
            drop(state.supersede(server_id));
        }
        let signal = AbortSignal::new();
        state.interactive.entry(server_id.to_owned()).or_default().push(signal.clone());
        Ok(McpOAuthOperation { server_id: server_id.to_owned(), generation: state.generation(server_id), signal })
    }

    /// `invalidate`: a config change supersedes every writer of this server.
    pub fn invalidate(&self, server_id: &str) {
        let ended = self.lock().supersede(server_id);
        for signal in ended {
            signal.abort(AbortReason::Message("MCP authorization was superseded by a config change.".to_owned()));
        }
    }

    /// `cancel`: the user stopped this server's waiting sign-ins. `false` when none was waiting.
    pub fn cancel(&self, server_id: &str) -> bool {
        let ended = {
            let mut state = self.lock();
            if !state.interactive.contains_key(server_id) {
                return false;
            }
            state.supersede(server_id)
        };
        for signal in ended {
            signal.abort(AbortReason::Cancelled);
        }
        true
    }

    /// `claimCommit`: make `operation` the one sign-in that may store its session, and end every
    /// other running sign-in of the server as completed elsewhere. `false` when `operation` is no
    /// longer current.
    pub fn claim_commit(&self, operation: &McpOAuthOperation) -> bool {
        let siblings = {
            let mut state = self.lock();
            if !Self::operation_is_current(&state, operation) {
                return false;
            }
            state.interactive.insert(operation.server_id.clone(), vec![operation.signal.clone()]).unwrap_or_default()
        };
        for signal in siblings.iter().filter(|signal| !signal.same(&operation.signal)) {
            signal.abort(AbortReason::CompletedElsewhere);
        }
        true
    }

    /// The loopback name this server's next dynamic-client sign-in should use, once one is known.
    pub fn loopback_host(&self, server_id: &str) -> Option<McpOAuthLoopbackHost> {
        self.lock().loopback_hosts.get(server_id).copied()
    }

    /// Remember the loopback name to use next for `server_id`.
    pub fn set_loopback_host(&self, server_id: &str, host: McpOAuthLoopbackHost) {
        self.lock().loopback_hosts.insert(server_id.to_owned(), host);
    }

    /// `suspend`: block new operations and every stale writer until the returned guard is dropped.
    #[must_use = "the cleanup must release the suspension"]
    pub fn suspend(self: &Arc<Self>, server_id: &str) -> SuspendGuard {
        self.invalidate(server_id);
        {
            let mut state = self.lock();
            *state.suspended.entry(server_id.to_owned()).or_insert(0) += 1;
        }
        SuspendGuard { gate: Arc::clone(self), server_id: server_id.to_owned(), active: true }
    }

    /// `end`: finish an operation; a superseded operation's end changes nothing.
    pub fn end(&self, operation: &McpOAuthOperation) {
        let mut state = self.lock();
        let Some(active) = state.interactive.get_mut(&operation.server_id) else { return };
        active.retain(|signal| !signal.same(&operation.signal));
        if active.is_empty() {
            state.interactive.remove(&operation.server_id);
        }
    }

    /// `isCurrent` for a background writer's snapshot (no interactive operation may own it).
    pub fn is_current(&self, generation: &McpOAuthGeneration) -> bool {
        let state = self.lock();
        !state.suspended.get(&generation.server_id).is_some_and(|count| *count > 0)
            && state.generation(&generation.server_id) == generation.generation
            && !state.interactive.contains_key(&generation.server_id)
    }

    /// `isCurrent` for an interactive operation (not aborted, still one of the active sign-ins).
    pub fn is_current_operation(&self, operation: &McpOAuthOperation) -> bool {
        Self::operation_is_current(&self.lock(), operation)
    }

    fn operation_is_current(state: &GateState, operation: &McpOAuthOperation) -> bool {
        !state.suspended.get(&operation.server_id).is_some_and(|count| *count > 0)
            && state.generation(&operation.server_id) == operation.generation
            && !operation.signal.is_aborted()
            && state.is_active(operation)
    }

    /// `canMutate`.
    pub fn can_mutate(&self, server_id: &str, generation: &McpOAuthGeneration) -> bool {
        generation.server_id == server_id && self.is_current(generation)
    }

    /// `canMutate` for an interactive operation.
    pub fn can_mutate_operation(&self, server_id: &str, operation: &McpOAuthOperation) -> bool {
        operation.server_id == server_id && self.is_current_operation(operation)
    }

    /// `assertMutationAllowed`.
    pub fn assert_mutation_allowed(&self, server_id: &str, generation: &McpOAuthGeneration) -> Result<(), String> {
        if self.can_mutate(server_id, generation) { Ok(()) } else { Err(MUTATION_IN_PROGRESS.to_owned()) }
    }

    /// `assertMutationAllowed` for an interactive operation.
    pub fn assert_mutation_allowed_operation(
        &self,
        server_id: &str,
        operation: &McpOAuthOperation,
    ) -> Result<(), String> {
        if self.can_mutate_operation(server_id, operation) { Ok(()) } else { Err(MUTATION_IN_PROGRESS.to_owned()) }
    }
}

/// Releases a [`McpOAuthOperationGate::suspend`]; idempotent.
#[derive(Debug)]
pub struct SuspendGuard {
    gate: Arc<McpOAuthOperationGate>,
    server_id: String,
    active: bool,
}

impl SuspendGuard {
    /// `release()`.
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        self.gate.invalidate(&self.server_id);
        let mut state = self.gate.lock();
        match state.suspended.get(&self.server_id).copied().unwrap_or(1) {
            remaining if remaining > 1 => {
                state.suspended.insert(self.server_id.clone(), remaining - 1);
            }
            _ => {
                state.suspended.remove(&self.server_id);
            }
        }
    }
}

impl Drop for SuspendGuard {
    fn drop(&mut self) {
        self.release_inner();
    }
}
