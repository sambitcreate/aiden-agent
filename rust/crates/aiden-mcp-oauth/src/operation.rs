//! `main/services/mcp-oauth-operation.ts`: OAuth generations per server, so credential cleanup
//! can permanently supersede a stale writer, a second interactive sign-in is refused, and a
//! cancelled sign-in frees its server at once.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::signal::{AbortReason, AbortSignal};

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

#[derive(Debug)]
struct ActiveOperation {
    generation: i64,
    signal: AbortSignal,
}

#[derive(Debug, Default)]
struct GateState {
    interactive: HashMap<String, ActiveOperation>,
    generations: HashMap<String, i64>,
    suspended: HashMap<String, usize>,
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
/// The error a duplicate interactive authorization reports.
pub const ALREADY_IN_PROGRESS: &str = "Authorization is already in progress for this MCP server.";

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
        let state = self.lock();
        McpOAuthGeneration {
            server_id: server_id.to_owned(),
            generation: state.generations.get(server_id).copied().unwrap_or(0),
        }
    }

    /// `begin`: start one interactive authorization.
    pub fn begin(&self, server_id: &str) -> Result<McpOAuthOperation, String> {
        let mut state = self.lock();
        if state.suspended.get(server_id).is_some_and(|count| *count > 0) {
            return Err(SUSPENDED.to_owned());
        }
        if state.interactive.contains_key(server_id) {
            return Err(ALREADY_IN_PROGRESS.to_owned());
        }
        let generation = state.generations.get(server_id).copied().unwrap_or(0) + 1;
        let signal = AbortSignal::new();
        state.generations.insert(server_id.to_owned(), generation);
        state.interactive.insert(server_id.to_owned(), ActiveOperation { generation, signal: signal.clone() });
        Ok(McpOAuthOperation { server_id: server_id.to_owned(), generation, signal })
    }

    /// `invalidate`: a config change supersedes every writer of this server.
    pub fn invalidate(&self, server_id: &str) {
        let mut state = self.lock();
        if let Some(active) = state.interactive.get(server_id) {
            active
                .signal
                .abort(AbortReason::Message("MCP authorization was superseded by a config change.".to_owned()));
        }
        let generation = state.generations.get(server_id).copied().unwrap_or(0) + 1;
        state.generations.insert(server_id.to_owned(), generation);
        state.interactive.remove(server_id);
    }

    /// `cancel`: the user stopped a waiting sign-in. `false` when nothing was waiting.
    pub fn cancel(&self, server_id: &str) -> bool {
        let mut state = self.lock();
        let Some(active) = state.interactive.remove(server_id) else { return false };
        active.signal.abort(AbortReason::Cancelled);
        let generation = state.generations.get(server_id).copied().unwrap_or(0) + 1;
        state.generations.insert(server_id.to_owned(), generation);
        true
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
        let current = state.interactive.get(&operation.server_id).map(|active| active.generation);
        if current == Some(operation.generation) {
            state.interactive.remove(&operation.server_id);
        }
    }

    /// `isCurrent` for a background writer's snapshot (no interactive operation may own it).
    pub fn is_current(&self, generation: &McpOAuthGeneration) -> bool {
        let state = self.lock();
        if state.suspended.get(&generation.server_id).is_some_and(|count| *count > 0) {
            return false;
        }
        if state.generations.get(&generation.server_id).copied().unwrap_or(0) != generation.generation {
            return false;
        }
        !state.interactive.contains_key(&generation.server_id)
    }

    /// `isCurrent` for an interactive operation (not aborted, still the active generation).
    pub fn is_current_operation(&self, operation: &McpOAuthOperation) -> bool {
        let state = self.lock();
        if state.suspended.get(&operation.server_id).is_some_and(|count| *count > 0) {
            return false;
        }
        if state.generations.get(&operation.server_id).copied().unwrap_or(0) != operation.generation {
            return false;
        }
        !operation.signal.is_aborted()
            && state.interactive.get(&operation.server_id).map(|active| active.generation) == Some(operation.generation)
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
