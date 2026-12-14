//! Bounded subagent nesting tree authority, shared tree budget ledger, and concurrency gate
//! (`subagent-nesting-core.ts` and `concurrency-gate.ts`).
//!
//! Enforces:
//! - exact depth-0 root -> depth-1 child -> depth-2 grandchild lineage (never depth 3);
//! - immutable shared `SubagentTreeFixedCeilingV2` (workspace, runtime, context);
//! - strict narrow-only capability and tool ceiling inheritance;
//! - shared atomic tree budget ledger (launches, active, queued, tokens, tool calls, turns,
//!   network operations, output chars, wall time) with deadlock-free parent-waiting slot release;
//! - global & per-generation concurrency gate (`SubagentConcurrencyGate`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::authority_v2::{MAX_SUBAGENT_TREE_DEPTH, SubagentCapabilitySetV2, subagent_capabilities_are_subset_v2};
use crate::safe_text::is_safe_subagent_identifier;
use crate::wire::{SubagentContextModeV2, SubagentExecutionModeV2};

const VALID_THINKING_LEVELS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const MAX_SUBAGENT_TREE_TURN_BUDGET: u32 = 512;
const MAX_SUBAGENT_TREE_NETWORK_BUDGET: u32 = 512;

/// Immutable node lineage identity inside a subagent tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTreeIdentityV2 {
    pub tree_root_id: String,
    pub run_id: String,
    pub parent_run_id: Option<String>,
    pub depth: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTreeWorkspaceCeilingV2 {
    pub generation_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub workspace_revision: String,
    pub owner_document_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTreeRuntimeCeilingV2 {
    pub provider_fingerprint: String,
    pub model_fingerprint: String,
    pub execution: SubagentExecutionModeV2,
    pub thinking_level: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTreeContextCeilingV2 {
    pub mode: SubagentContextModeV2,
    pub revision: String,
    pub max_input_tokens: u64,
}

/// Shared immutable ceiling inherited verbatim by every descendant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTreeFixedCeilingV2 {
    pub workspace: SubagentTreeWorkspaceCeilingV2,
    pub runtime: SubagentTreeRuntimeCeilingV2,
    pub context: SubagentTreeContextCeilingV2,
}

/// Minted tree node (`SubagentTreeNodeV2`). Private `minted` marker ensures callers cannot forge
/// a parent authority outside `create_subagent_tree_root_v2` / `create_subagent_tree_descendant_v2`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::manual_non_exhaustive)]
pub struct SubagentTreeNodeV2 {
    pub identity: SubagentTreeIdentityV2,
    pub fixed_ceiling: Arc<SubagentTreeFixedCeilingV2>,
    pub capabilities: SubagentCapabilitySetV2,
    pub tool_names: Vec<String>,
    _minted: (),
}

fn validate_private_text(value: &str, field: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 256 || value.contains('\0') {
        return Err(format!("Invalid subagent tree {field}."));
    }
    Ok(())
}

fn validate_tool_names(names: &[String]) -> Result<(), String> {
    if names.len() > 128 {
        return Err("Invalid subagent tree tool ceiling.".to_owned());
    }
    let mut seen = HashSet::new();
    for name in names {
        if name.is_empty()
            || name.len() > 128
            || !name.as_bytes()[0].is_ascii_alphanumeric()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
            || !seen.insert(name.as_str())
        {
            return Err("Invalid or duplicate subagent tree tool ceiling.".to_owned());
        }
    }
    Ok(())
}

/// Creates a minted depth-0 tree root (`createSubagentTreeRootV2`).
pub fn create_subagent_tree_root_v2(
    tree_root_id: impl Into<String>,
    run_id: impl Into<String>,
    fixed_ceiling: SubagentTreeFixedCeilingV2,
    capabilities: SubagentCapabilitySetV2,
    tool_names: Vec<String>,
) -> Result<SubagentTreeNodeV2, String> {
    let tree_root_id = tree_root_id.into();
    let run_id = run_id.into();
    if !is_safe_subagent_identifier(&tree_root_id) || !is_safe_subagent_identifier(&run_id) {
        return Err("Invalid subagent tree root identity.".to_owned());
    }
    if tree_root_id != run_id {
        return Err("A subagent tree root must identify itself.".to_owned());
    }
    if !is_safe_subagent_identifier(&fixed_ceiling.workspace.generation_id)
        || !is_safe_subagent_identifier(&fixed_ceiling.workspace.chat_id)
        || !is_safe_subagent_identifier(&fixed_ceiling.workspace.workspace_id)
    {
        return Err("Invalid subagent tree workspace identity.".to_owned());
    }
    validate_private_text(&fixed_ceiling.workspace.workspace_revision, "workspace revision")?;
    validate_private_text(&fixed_ceiling.workspace.owner_document_id, "renderer owner")?;
    validate_private_text(&fixed_ceiling.runtime.provider_fingerprint, "provider fingerprint")?;
    validate_private_text(&fixed_ceiling.runtime.model_fingerprint, "model fingerprint")?;
    if !VALID_THINKING_LEVELS.contains(&fixed_ceiling.runtime.thinking_level.as_str()) {
        return Err("Invalid subagent tree fixed ceiling thinkingLevel.".to_owned());
    }
    validate_private_text(&fixed_ceiling.context.revision, "context revision")?;
    if fixed_ceiling.context.max_input_tokens == 0 || fixed_ceiling.context.max_input_tokens > 10_000_000 {
        return Err("Invalid subagent tree context ceiling.".to_owned());
    }
    validate_tool_names(&tool_names)?;
    Ok(SubagentTreeNodeV2 {
        identity: SubagentTreeIdentityV2 { tree_root_id, run_id, parent_run_id: None, depth: 0 },
        fixed_ceiling: Arc::new(fixed_ceiling),
        capabilities,
        tool_names,
        _minted: (),
    })
}

/// Derives a minted descendant from a minted parent (`createSubagentTreeDescendantV2`).
/// Never widens depth (> 2), capabilities, or tool ceiling; shares `fixed_ceiling` verbatim.
pub fn create_subagent_tree_descendant_v2(
    parent: &SubagentTreeNodeV2,
    run_id: impl Into<String>,
    capabilities: SubagentCapabilitySetV2,
    tool_names: Vec<String>,
) -> Result<SubagentTreeNodeV2, String> {
    let run_id = run_id.into();
    let depth = parent.identity.depth + 1;
    if depth > MAX_SUBAGENT_TREE_DEPTH {
        return Err(format!("Subagent nesting cannot exceed depth {MAX_SUBAGENT_TREE_DEPTH}."));
    }
    if !is_safe_subagent_identifier(&run_id) {
        return Err("Invalid subagent tree run identity.".to_owned());
    }
    if run_id == parent.identity.run_id || run_id == parent.identity.tree_root_id {
        return Err("A subagent tree descendant requires a fresh run identity.".to_owned());
    }
    if !subagent_capabilities_are_subset_v2(&capabilities, &parent.capabilities) {
        return Err("A subagent tree descendant cannot widen its capability ceiling.".to_owned());
    }
    validate_tool_names(&tool_names)?;
    let parent_tools: HashSet<&str> = parent.tool_names.iter().map(String::as_str).collect();
    if tool_names.iter().any(|t| !parent_tools.contains(t.as_str())) {
        return Err("A subagent tree descendant cannot widen its tool ceiling.".to_owned());
    }
    Ok(SubagentTreeNodeV2 {
        identity: SubagentTreeIdentityV2 {
            tree_root_id: parent.identity.tree_root_id.clone(),
            run_id,
            parent_run_id: (depth > 1).then(|| parent.identity.run_id.clone()),
            depth,
        },
        fixed_ceiling: Arc::clone(&parent.fixed_ceiling),
        capabilities,
        tool_names,
        _minted: (),
    })
}

/// Tree-wide resource ceilings (`SubagentTreeBudgetLimitsV2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTreeBudgetLimitsV2 {
    pub max_depth: u32,
    pub max_launches: u32,
    pub max_active: u32,
    pub max_queued: u32,
    pub max_tokens: u64,
    pub max_tool_calls: u32,
    pub max_turns: u32,
    pub max_network_operations: u32,
    pub max_wall_time_ms: i64,
    pub max_output_chars: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentTreeBudgetDimension {
    Tokens,
    ToolCalls,
    OutputChars,
    Turns,
    NetworkOperations,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("Subagent tree {dimension:?} budget exhausted ({attempted} attempted; {limit} allowed).")]
pub struct SubagentTreeBudgetExhaustedError {
    pub dimension: SubagentTreeBudgetDimension,
    pub attempted: u64,
    pub limit: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTreeBudgetSnapshotV2 {
    pub tokens: u64,
    pub tool_calls: u32,
    pub output_chars: u64,
    pub turns: u32,
    pub network_operations: u32,
    pub launched: u32,
    pub active: u32,
    pub queued: u32,
    pub elapsed_wall_time_ms: i64,
    pub expired: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerRunState {
    Queued,
    Active,
    Waiting,
    Terminal,
}

struct LedgerInner {
    started_at: i64,
    max_turns: u32,
    max_network_operations: u32,
    launched: u32,
    tokens: u64,
    tool_calls: u32,
    turns: u32,
    network_operations: u32,
    output_chars: u64,
    runs: HashMap<String, LedgerRunState>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubagentTreeUsageDeltaV2 {
    pub tokens: u64,
    pub tool_calls: u32,
    pub output_chars: u64,
    pub turns: u32,
    pub network_operations: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescendantReservationV2 {
    pub parent_run_id: String,
    pub run_ids: Vec<String>,
}

/// Atomic tree-wide budget & lifecycle ledger (`SubagentTreeBudgetLedgerV2`).
pub struct SubagentTreeBudgetLedgerV2 {
    limits: SubagentTreeBudgetLimitsV2,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    inner: Mutex<LedgerInner>,
}

impl SubagentTreeBudgetLedgerV2 {
    pub fn new(
        limits: SubagentTreeBudgetLimitsV2,
        now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    ) -> Result<Self, String> {
        if limits.max_depth == 0
            || limits.max_depth > MAX_SUBAGENT_TREE_DEPTH
            || limits.max_launches == 0
            || limits.max_active == 0
            || limits.max_turns == 0
            || limits.max_turns > MAX_SUBAGENT_TREE_TURN_BUDGET
            || limits.max_network_operations > MAX_SUBAGENT_TREE_NETWORK_BUDGET
            || limits.max_wall_time_ms <= 0
        {
            return Err("Invalid subagent tree budget limits.".to_owned());
        }
        let now = now.unwrap_or_else(|| Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())));
        let started_at = now().max(0);
        let init_turns = limits.max_turns;
        let init_net = limits.max_network_operations;
        Ok(Self {
            limits,
            now,
            inner: Mutex::new(LedgerInner {
                started_at,
                max_turns: init_turns,
                max_network_operations: init_net,
                launched: 0,
                tokens: 0,
                tool_calls: 0,
                turns: 0,
                network_operations: 0,
                output_chars: 0,
                runs: HashMap::new(),
            }),
        })
    }

    pub fn limits(&self) -> SubagentTreeBudgetLimitsV2 {
        let guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        SubagentTreeBudgetLimitsV2 {
            max_turns: guard.max_turns,
            max_network_operations: guard.max_network_operations,
            ..self.limits.clone()
        }
    }

    pub fn state_of(&self, run_id: &str) -> Option<&'static str> {
        let guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.runs.get(run_id).map(|s| match s {
            LedgerRunState::Queued => "queued",
            LedgerRunState::Active => "active",
            LedgerRunState::Waiting => "waiting",
            LedgerRunState::Terminal => "terminal",
        })
    }

    pub fn cancel_queued(&self, run_id: &str) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.runs.get(run_id) == Some(&LedgerRunState::Queued) {
            guard.runs.insert(run_id.to_owned(), LedgerRunState::Terminal);
            return true;
        }
        false
    }

    /// Atomically reserves descendants and suspends an active parent (`Active -> Waiting`).
    pub fn reserve_descendants_and_suspend_parent(
        &self,
        parent_run_id: &str,
        descendants: &[SubagentTreeNodeV2],
    ) -> Result<DescendantReservationV2, String> {
        if descendants.is_empty() {
            return Err("Subagent descendant batch must be non-empty.".to_owned());
        }
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.runs.get(parent_run_id) != Some(&LedgerRunState::Active) {
            return Err("Parent run must be active to launch descendants.".to_owned());
        }
        let elapsed = (self.now)().saturating_sub(guard.started_at);
        if elapsed >= self.limits.max_wall_time_ms {
            return Err("Subagent tree wall-time budget expired.".to_owned());
        }
        let count = descendants.len() as u32;
        if guard.launched.saturating_add(count) > self.limits.max_launches {
            return Err("Subagent tree launch budget exhausted.".to_owned());
        }
        let queued =
            guard.runs.values().filter(|&&s| s == LedgerRunState::Queued || s == LedgerRunState::Waiting).count()
                as u32;
        // Parent moves Active -> Waiting (+1 queued/waiting) plus `count` descendants.
        if queued.saturating_add(count).saturating_add(1) > self.limits.max_queued {
            return Err("Subagent tree queued capacity exhausted.".to_owned());
        }
        for d in descendants {
            if d.identity.depth > self.limits.max_depth {
                return Err(format!(
                    "Subagent tree depth {} exceeds maxDepth {}.",
                    d.identity.depth, self.limits.max_depth
                ));
            }
            if guard.runs.contains_key(&d.identity.run_id) {
                return Err("Subagent tree run identity reused.".to_owned());
            }
        }
        guard.launched += count;
        guard.runs.insert(parent_run_id.to_owned(), LedgerRunState::Waiting);
        let mut run_ids = Vec::with_capacity(descendants.len());
        for d in descendants {
            guard.runs.insert(d.identity.run_id.clone(), LedgerRunState::Queued);
            run_ids.push(d.identity.run_id.clone());
        }
        Ok(DescendantReservationV2 { parent_run_id: parent_run_id.to_owned(), run_ids })
    }

    /// Extends aggregate turn and network-operation ceilings atomically within the 512 tree bounds.
    pub fn extend_allowance(&self, turns: u32, network_operations: u32) -> Result<(), String> {
        if turns == 0 {
            return Err("Invalid subagent tree turn extension.".to_owned());
        }
        if network_operations == 0 {
            return Err("Invalid subagent tree network-operation extension.".to_owned());
        }
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let next_turns = guard.max_turns.saturating_add(turns);
        if next_turns > MAX_SUBAGENT_TREE_TURN_BUDGET {
            return Err(format!(
                "Subagent tree turns budget exhausted ({next_turns} attempted; {MAX_SUBAGENT_TREE_TURN_BUDGET} allowed)."
            ));
        }
        let next_net = guard.max_network_operations.saturating_add(network_operations);
        if next_net > MAX_SUBAGENT_TREE_NETWORK_BUDGET {
            return Err(format!(
                "Subagent tree network operations budget exhausted ({next_net} attempted; {MAX_SUBAGENT_TREE_NETWORK_BUDGET} allowed)."
            ));
        }
        guard.max_turns = next_turns;
        guard.max_network_operations = next_net;
        Ok(())
    }

    /// Atomically checks wall time and all 5 usage dimensions before charging any dimension.
    pub fn consume_usage(&self, delta: SubagentTreeUsageDeltaV2) -> Result<(), String> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let elapsed = (self.now)().saturating_sub(guard.started_at);
        if elapsed >= self.limits.max_wall_time_ms {
            return Err("Subagent tree wall-time budget expired.".to_owned());
        }
        let next_tokens = guard.tokens.saturating_add(delta.tokens);
        if next_tokens > self.limits.max_tokens {
            return Err(format!(
                "Subagent tree tokens budget exhausted ({next_tokens} attempted; {} allowed); start a new parent turn.",
                self.limits.max_tokens
            ));
        }
        let next_tools = guard.tool_calls.saturating_add(delta.tool_calls);
        if next_tools > self.limits.max_tool_calls {
            return Err(format!(
                "Subagent tree tool calls budget exhausted ({next_tools} attempted; {} allowed).",
                self.limits.max_tool_calls
            ));
        }
        let next_out = guard.output_chars.saturating_add(delta.output_chars);
        if next_out > self.limits.max_output_chars {
            return Err(format!(
                "Subagent tree output chars budget exhausted ({next_out} attempted; {} allowed).",
                self.limits.max_output_chars
            ));
        }
        let next_turns = guard.turns.saturating_add(delta.turns);
        if next_turns > guard.max_turns {
            return Err(format!(
                "Subagent tree turns budget exhausted ({next_turns} attempted; {} allowed).",
                guard.max_turns
            ));
        }
        let next_net = guard.network_operations.saturating_add(delta.network_operations);
        if next_net > guard.max_network_operations {
            return Err(format!(
                "Subagent tree network operations budget exhausted ({next_net} attempted; {} allowed).",
                guard.max_network_operations
            ));
        }
        guard.tokens = next_tokens;
        guard.tool_calls = next_tools;
        guard.output_chars = next_out;
        guard.turns = next_turns;
        guard.network_operations = next_net;
        Ok(())
    }

    pub fn reserve_batch(&self, run_ids: &[String], depth: u32) -> Result<(), String> {
        if depth > self.limits.max_depth {
            return Err(format!("Subagent tree depth {depth} exceeds maxDepth {}.", self.limits.max_depth));
        }
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let elapsed = (self.now)().saturating_sub(guard.started_at);
        if elapsed >= self.limits.max_wall_time_ms {
            return Err("Subagent tree wall-time budget expired.".to_owned());
        }
        let count = run_ids.len() as u32;
        if guard.launched.saturating_add(count) > self.limits.max_launches {
            return Err("Subagent tree launch budget exhausted.".to_owned());
        }
        let queued = guard.runs.values().filter(|&&s| s == LedgerRunState::Queued).count() as u32;
        if queued.saturating_add(count) > self.limits.max_queued {
            return Err("Subagent tree queued capacity exhausted.".to_owned());
        }
        for id in run_ids {
            if guard.runs.contains_key(id) {
                return Err("Subagent tree run identity reused.".to_owned());
            }
        }
        guard.launched += count;
        for id in run_ids {
            guard.runs.insert(id.clone(), LedgerRunState::Queued);
        }
        Ok(())
    }

    pub fn mark_active(&self, run_id: &str) -> Result<(), String> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = guard.runs.values().filter(|&&s| s == LedgerRunState::Active).count() as u32;
        if active >= self.limits.max_active {
            return Err("Subagent tree active concurrency limit reached.".to_owned());
        }
        guard.runs.insert(run_id.to_owned(), LedgerRunState::Active);
        Ok(())
    }

    /// Releases the parent's active slot while it awaits nested children (prevents deadlock!).
    pub fn mark_waiting(&self, run_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.runs.get(run_id) == Some(&LedgerRunState::Active) {
            guard.runs.insert(run_id.to_owned(), LedgerRunState::Waiting);
        }
    }

    pub fn mark_terminal(&self, run_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.runs.insert(run_id.to_owned(), LedgerRunState::Terminal);
    }

    pub fn charge_tokens(&self, delta: u64) -> Result<(), SubagentTreeBudgetExhaustedError> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = guard.tokens.saturating_add(delta);
        if next > self.limits.max_tokens {
            return Err(SubagentTreeBudgetExhaustedError {
                dimension: SubagentTreeBudgetDimension::Tokens,
                attempted: next,
                limit: self.limits.max_tokens,
            });
        }
        guard.tokens = next;
        Ok(())
    }

    pub fn charge_tool_call(&self, delta: u32) -> Result<(), SubagentTreeBudgetExhaustedError> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = guard.tool_calls.saturating_add(delta);
        if next > self.limits.max_tool_calls {
            return Err(SubagentTreeBudgetExhaustedError {
                dimension: SubagentTreeBudgetDimension::ToolCalls,
                attempted: next as u64,
                limit: self.limits.max_tool_calls as u64,
            });
        }
        guard.tool_calls = next;
        Ok(())
    }

    pub fn charge_turns(&self, delta: u32) -> Result<(), SubagentTreeBudgetExhaustedError> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = guard.turns.saturating_add(delta);
        if next > guard.max_turns {
            return Err(SubagentTreeBudgetExhaustedError {
                dimension: SubagentTreeBudgetDimension::Turns,
                attempted: next as u64,
                limit: guard.max_turns as u64,
            });
        }
        guard.turns = next;
        Ok(())
    }

    pub fn charge_network_ops(&self, delta: u32) -> Result<(), SubagentTreeBudgetExhaustedError> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = guard.network_operations.saturating_add(delta);
        if next > guard.max_network_operations {
            return Err(SubagentTreeBudgetExhaustedError {
                dimension: SubagentTreeBudgetDimension::NetworkOperations,
                attempted: next as u64,
                limit: guard.max_network_operations as u64,
            });
        }
        guard.network_operations = next;
        Ok(())
    }

    pub fn charge_output_chars(&self, delta: u64) -> Result<(), SubagentTreeBudgetExhaustedError> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = guard.output_chars.saturating_add(delta);
        if next > self.limits.max_output_chars {
            return Err(SubagentTreeBudgetExhaustedError {
                dimension: SubagentTreeBudgetDimension::OutputChars,
                attempted: next,
                limit: self.limits.max_output_chars,
            });
        }
        guard.output_chars = next;
        Ok(())
    }

    pub fn snapshot(&self) -> SubagentTreeBudgetSnapshotV2 {
        let guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let elapsed = (self.now)().saturating_sub(guard.started_at).max(0);
        let active = guard.runs.values().filter(|&&s| s == LedgerRunState::Active).count() as u32;
        let queued =
            guard.runs.values().filter(|&&s| s == LedgerRunState::Queued || s == LedgerRunState::Waiting).count()
                as u32;
        SubagentTreeBudgetSnapshotV2 {
            tokens: guard.tokens,
            tool_calls: guard.tool_calls,
            output_chars: guard.output_chars,
            turns: guard.turns,
            network_operations: guard.network_operations,
            launched: guard.launched,
            active,
            queued,
            elapsed_wall_time_ms: elapsed,
            expired: elapsed >= self.limits.max_wall_time_ms,
        }
    }
}

/// Global + per-generation concurrency gate (`SubagentConcurrencyGate`).
pub struct SubagentConcurrencyGate {
    global_limit: usize,
    per_generation_limit: usize,
    max_queued: Option<usize>,
    queued: Arc<std::sync::atomic::AtomicUsize>,
    global: Arc<Semaphore>,
    per_generation: Mutex<HashMap<String, Arc<Semaphore>>>,
}

/// Held concurrency lease automatically releasing both permits on drop.
pub struct SubagentConcurrencyLease {
    _global: OwnedSemaphorePermit,
    _generation: OwnedSemaphorePermit,
}

impl SubagentConcurrencyGate {
    pub fn new(global_limit: usize, per_generation_limit: usize) -> Self {
        Self::with_queue_limit(global_limit, per_generation_limit, None)
    }

    pub fn with_queue_limit(global_limit: usize, per_generation_limit: usize, max_queued: Option<usize>) -> Self {
        let global_limit = global_limit.max(1);
        let per_generation_limit = per_generation_limit.max(1).min(global_limit);
        Self {
            global_limit,
            per_generation_limit,
            max_queued,
            queued: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            global: Arc::new(Semaphore::new(global_limit)),
            per_generation: Mutex::new(HashMap::new()),
        }
    }

    pub fn global_limit(&self) -> usize {
        self.global_limit
    }

    pub fn per_generation_limit(&self) -> usize {
        self.per_generation_limit
    }

    pub fn active_count(&self) -> usize {
        self.global_limit - self.global.available_permits()
    }

    pub fn queued_count(&self) -> usize {
        self.queued.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Acquires both the per-generation and global permits (per-generation first to prevent
    /// one generation from starving global slots). Rejects when `max_queued` would be exceeded.
    pub async fn acquire(&self, generation_id: &str) -> Result<SubagentConcurrencyLease, String> {
        let gen_sem = {
            let mut map = self.per_generation.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(generation_id.to_owned())
                .or_insert_with(|| Arc::new(Semaphore::new(self.per_generation_limit)))
                .clone()
        };
        if let (Ok(gp), Ok(glp)) = (gen_sem.clone().try_acquire_owned(), self.global.clone().try_acquire_owned()) {
            return Ok(SubagentConcurrencyLease { _global: glp, _generation: gp });
        }
        if let Some(cap) = self.max_queued {
            let prev = self.queued.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            if prev >= cap {
                self.queued.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                return Err("The app-wide subagent queue limit was reached.".to_owned());
            }
        } else {
            self.queued.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        struct QueueGuard(Arc<std::sync::atomic::AtomicUsize>);
        impl Drop for QueueGuard {
            fn drop(&mut self) {
                self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
            }
        }
        let _qguard = QueueGuard(self.queued.clone());
        let gen_permit = gen_sem.acquire_owned().await.map_err(|_| "Concurrency gate closed.".to_owned())?;
        let global_permit =
            self.global.clone().acquire_owned().await.map_err(|_| "Concurrency gate closed.".to_owned())?;
        Ok(SubagentConcurrencyLease { _global: global_permit, _generation: gen_permit })
    }
}

pub const DEFAULT_FOREGROUND_HOSTED_CONCURRENCY: usize = 2;
pub const DEFAULT_BACKGROUND_HOSTED_CONCURRENCY: usize = 4;
pub const DEFAULT_LOCAL_CONCURRENCY: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentDeploymentLane {
    Hosted,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentLaneConcurrencyConfig {
    pub hosted: usize,
    pub local: usize,
    pub background_hosted: usize,
}

impl Default for SubagentLaneConcurrencyConfig {
    fn default() -> Self {
        Self {
            hosted: DEFAULT_FOREGROUND_HOSTED_CONCURRENCY,
            local: DEFAULT_LOCAL_CONCURRENCY,
            background_hosted: DEFAULT_BACKGROUND_HOSTED_CONCURRENCY,
        }
    }
}

struct LaneGateState {
    fg_hosted_active: usize,
    bg_hosted_active: usize,
    local_active: usize,
    fg_hosted_waiters: std::collections::VecDeque<tokio::sync::oneshot::Sender<()>>,
    bg_hosted_waiters: std::collections::VecDeque<tokio::sync::oneshot::Sender<()>>,
    local_fg_waiters: std::collections::VecDeque<tokio::sync::oneshot::Sender<()>>,
    local_bg_waiters: std::collections::VecDeque<tokio::sync::oneshot::Sender<()>>,
}

/// Lane-aware concurrency gate matching TS `concurrency-gate.ts`:
/// - isolates foreground hosted (default 2) and background hosted (default 4) lanes;
/// - shares local (default 1) across both lanes while prioritizing foreground waiters over background;
/// - idempotent release and fail-closed slot limit validation.
pub struct SubagentLaneConcurrencyGate {
    cfg: SubagentLaneConcurrencyConfig,
    state: Arc<Mutex<LaneGateState>>,
}

pub struct SubagentLaneLease {
    gate_state: Arc<Mutex<LaneGateState>>,
    lane: SubagentDeploymentLane,
    execution: SubagentExecutionModeV2,
    released: std::sync::atomic::AtomicBool,
}

impl SubagentLaneLease {
    pub fn release(&self) {
        if self.released.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let mut st = self.gate_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match (self.lane, self.execution) {
            (SubagentDeploymentLane::Hosted, SubagentExecutionModeV2::Foreground) => {
                if let Some(tx) = st.fg_hosted_waiters.pop_front() {
                    let _sent = tx.send(());
                } else {
                    st.fg_hosted_active = st.fg_hosted_active.saturating_sub(1);
                }
            }
            (SubagentDeploymentLane::Hosted, SubagentExecutionModeV2::Background) => {
                if let Some(tx) = st.bg_hosted_waiters.pop_front() {
                    let _sent = tx.send(());
                } else {
                    st.bg_hosted_active = st.bg_hosted_active.saturating_sub(1);
                }
            }
            (SubagentDeploymentLane::Local, _) => {
                // Prioritize foreground waiters over background waiters on the shared local slot.
                if let Some(tx) = st.local_fg_waiters.pop_front() {
                    let _sent = tx.send(());
                } else if let Some(tx) = st.local_bg_waiters.pop_front() {
                    let _sent = tx.send(());
                } else {
                    st.local_active = st.local_active.saturating_sub(1);
                }
            }
        }
    }
}

impl Drop for SubagentLaneLease {
    fn drop(&mut self) {
        self.release();
    }
}

impl SubagentLaneConcurrencyGate {
    pub fn new(cfg: SubagentLaneConcurrencyConfig) -> Result<Self, String> {
        if cfg.hosted == 0 || cfg.local == 0 || cfg.background_hosted == 0 {
            return Err("Invalid subagent concurrency slot limit: limits must be >= 1.".to_owned());
        }
        Ok(Self {
            cfg,
            state: Arc::new(Mutex::new(LaneGateState {
                fg_hosted_active: 0,
                bg_hosted_active: 0,
                local_active: 0,
                fg_hosted_waiters: std::collections::VecDeque::new(),
                bg_hosted_waiters: std::collections::VecDeque::new(),
                local_fg_waiters: std::collections::VecDeque::new(),
                local_bg_waiters: std::collections::VecDeque::new(),
            })),
        })
    }

    pub fn active_count(&self) -> usize {
        let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.fg_hosted_active + st.bg_hosted_active + st.local_active
    }

    pub fn queued_count(&self) -> usize {
        let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.fg_hosted_waiters.len() + st.bg_hosted_waiters.len() + st.local_fg_waiters.len() + st.local_bg_waiters.len()
    }

    pub async fn acquire(
        &self,
        lane: SubagentDeploymentLane,
        execution: SubagentExecutionModeV2,
    ) -> Result<SubagentLaneLease, String> {
        let rx_opt = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match (lane, execution) {
                (SubagentDeploymentLane::Hosted, SubagentExecutionModeV2::Foreground) => {
                    if st.fg_hosted_active < self.cfg.hosted {
                        st.fg_hosted_active += 1;
                        None
                    } else {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        st.fg_hosted_waiters.push_back(tx);
                        Some(rx)
                    }
                }
                (SubagentDeploymentLane::Hosted, SubagentExecutionModeV2::Background) => {
                    if st.bg_hosted_active < self.cfg.background_hosted {
                        st.bg_hosted_active += 1;
                        None
                    } else {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        st.bg_hosted_waiters.push_back(tx);
                        Some(rx)
                    }
                }
                (SubagentDeploymentLane::Local, SubagentExecutionModeV2::Foreground) => {
                    if st.local_active < self.cfg.local {
                        st.local_active += 1;
                        None
                    } else {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        st.local_fg_waiters.push_back(tx);
                        Some(rx)
                    }
                }
                (SubagentDeploymentLane::Local, SubagentExecutionModeV2::Background) => {
                    if st.local_active < self.cfg.local {
                        st.local_active += 1;
                        None
                    } else {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        st.local_bg_waiters.push_back(tx);
                        Some(rx)
                    }
                }
            }
        };
        if let Some(rx) = rx_opt {
            rx.await.map_err(|_| "Concurrency gate closed.".to_owned())?;
        }
        Ok(SubagentLaneLease {
            gate_state: Arc::clone(&self.state),
            lane,
            execution,
            released: std::sync::atomic::AtomicBool::new(false),
        })
    }
}

// ---------------------------------------------------------------------------------------------
// SubagentTreeSchedulerV2 (TS `subagent-nesting-core.ts`)
// ---------------------------------------------------------------------------------------------

/// A scheduled task's settled value (TS `unknown`).
pub type SubagentTreeTaskValue = serde_json::Value;

/// Boxed task future.
pub type SubagentTreeTaskFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<SubagentTreeTaskValue, String>> + Send>>;

/// TS `execute(lease)`.
/// The future [`SubagentTreeExecutionLeaseV2::run_descendants`] returns.
pub type SubagentTreeDescendantsFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<SubagentTreeTaskValue>, String>> + Send>>;
pub type SubagentTreeExecuteFn = Box<dyn FnOnce(SubagentTreeExecutionLeaseV2) -> SubagentTreeTaskFuture + Send>;

/// TS `SubagentTreeSchedulerTaskV2`.
pub struct SubagentTreeSchedulerTaskV2 {
    pub node: SubagentTreeNodeV2,
    pub deployment: SubagentDeploymentLane,
    pub execute: SubagentTreeExecuteFn,
    /// Exact per-run value returned when this task is stopped before dispatch.
    pub cancelled_result: Option<SubagentTreeTaskValue>,
}

/// TS `SubagentTreeExecutionLeaseV2`.
#[derive(Clone)]
pub struct SubagentTreeExecutionLeaseV2 {
    pub node: SubagentTreeNodeV2,
    pub signal: tokio_util::sync::CancellationToken,
    scheduler: Arc<SubagentTreeSchedulerV2>,
    run_id: String,
}

impl SubagentTreeExecutionLeaseV2 {
    /// TS `lease.runDescendants(tasks)`: validation and the atomic ledger reservation happen
    /// synchronously (a refused fan-out returns `Err` and leaves this lease running); the
    /// returned future settles every descendant, then waits for this parent's resume slot.
    pub fn run_descendants(
        &self,
        tasks: Vec<SubagentTreeSchedulerTaskV2>,
    ) -> Result<SubagentTreeDescendantsFuture, String> {
        SubagentTreeSchedulerV2::run_descendants(&self.scheduler, &self.run_id, tasks)
    }

    /// TS `lease.cancelRun(runId, reason)`.
    pub fn cancel_run(&self, run_id: &str, reason: Option<&str>) -> bool {
        self.scheduler.cancel_run(run_id, reason)
    }

    /// The tree's shared budget ledger (TS `tree.ledger`).
    pub fn ledger(&self) -> &Arc<SubagentTreeBudgetLedgerV2> {
        self.scheduler.ledger()
    }

    /// [`Self::run_descendants`] for callers that run each descendant's body themselves: the
    /// reservation is atomic and synchronous; each admission resolves once the scheduler
    /// dispatches it, and the returned future (await it after every descendant settled) waits
    /// for this parent's resume slot.
    pub fn admit_descendants(
        &self,
        tasks: Vec<(SubagentTreeNodeV2, SubagentDeploymentLane)>,
    ) -> Result<(Vec<SubagentTreeAdmissionV2>, SubagentTreeDescendantsFuture), String> {
        let (gated, admissions) = gate_tasks(tasks);
        let resume = SubagentTreeSchedulerV2::run_descendants(&self.scheduler, &self.run_id, gated)?;
        Ok((admissions, resume))
    }
}

/// One scheduled run whose body the caller executes (see [`SubagentTreeSchedulerV2::admit`]).
pub struct SubagentTreeAdmissionV2 {
    run_id: String,
    lease: tokio::sync::oneshot::Receiver<SubagentTreeExecutionLeaseV2>,
    done: tokio::sync::oneshot::Sender<()>,
}

/// Holds a dispatched run's execution slot; dropping it settles the run in the scheduler.
pub struct SubagentTreeRunGuardV2 {
    pub lease: SubagentTreeExecutionLeaseV2,
    done: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Drop for SubagentTreeRunGuardV2 {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            done.send(()).ok();
        }
    }
}

impl SubagentTreeAdmissionV2 {
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Waits for dispatch. `None`: the run was stopped (cancelled or the tree aborted) before it
    /// started, and its slot was never taken.
    pub async fn dispatched(self) -> Option<SubagentTreeRunGuardV2> {
        let lease = self.lease.await.ok()?;
        Some(SubagentTreeRunGuardV2 { lease, done: Some(self.done) })
    }
}

fn gate_tasks(
    tasks: Vec<(SubagentTreeNodeV2, SubagentDeploymentLane)>,
) -> (Vec<SubagentTreeSchedulerTaskV2>, Vec<SubagentTreeAdmissionV2>) {
    let mut gated = Vec::with_capacity(tasks.len());
    let mut admissions = Vec::with_capacity(tasks.len());
    for (node, deployment) in tasks {
        let (lease_tx, lease_rx) = tokio::sync::oneshot::channel::<SubagentTreeExecutionLeaseV2>();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        admissions.push(SubagentTreeAdmissionV2 {
            run_id: node.identity.run_id.clone(),
            lease: lease_rx,
            done: done_tx,
        });
        gated.push(SubagentTreeSchedulerTaskV2 {
            node,
            deployment,
            cancelled_result: Some(serde_json::Value::Null),
            execute: Box::new(move |lease| {
                Box::pin(async move {
                    if lease_tx.send(lease).is_ok() {
                        drop(done_rx.await);
                    }
                    Ok(serde_json::Value::Null)
                })
            }),
        });
    }
    (gated, admissions)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchedulerState {
    Queued,
    Running,
    Waiting,
    Settled,
}

struct SchedulerEntry {
    node: SubagentTreeNodeV2,
    deployment: SubagentDeploymentLane,
    sequence: u64,
    state: SchedulerState,
    holds_capacity: bool,
    delegating: bool,
    cancelled_result: Option<SubagentTreeTaskValue>,
    execute: Option<SubagentTreeExecuteFn>,
    done: Option<tokio::sync::oneshot::Sender<Result<SubagentTreeTaskValue, String>>>,
}

impl SchedulerEntry {
    fn settle(&mut self, result: Result<SubagentTreeTaskValue, String>) {
        if let Some(done) = self.done.take() {
            drop(done.send(result));
        }
    }
}

struct DispatchItem {
    run_id: String,
    resume: bool,
    resume_tx: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
}

struct SchedulerInner {
    active_hosted: u32,
    active_local: u32,
    queue: Vec<DispatchItem>,
    entries: HashMap<String, SchedulerEntry>,
    sequence: u64,
    abort_reason: Option<String>,
}

impl SchedulerInner {
    fn active_mut(&mut self, lane: SubagentDeploymentLane) -> &mut u32 {
        match lane {
            SubagentDeploymentLane::Hosted => &mut self.active_hosted,
            SubagentDeploymentLane::Local => &mut self.active_local,
        }
    }
}

type SettleReceivers = Vec<tokio::sync::oneshot::Receiver<Result<SubagentTreeTaskValue, String>>>;

/// TS `SubagentTreeSchedulerV2`: per-deployment execution slots over one shared tree ledger.
/// Waiting parents hold a reserved resume slot, not execution, so a nested batch can run under a
/// local limit of one.
pub struct SubagentTreeSchedulerV2 {
    ledger: Arc<SubagentTreeBudgetLedgerV2>,
    hosted_limit: u32,
    local_limit: u32,
    inner: Mutex<SchedulerInner>,
    signal: tokio_util::sync::CancellationToken,
}

const SUBAGENT_TREE_CANCELLED: &str = "Subagent tree cancelled.";

impl SubagentTreeSchedulerV2 {
    /// TS `new SubagentTreeSchedulerV2(ledger, { hosted, local })` (each 1..=32).
    pub fn new(ledger: Arc<SubagentTreeBudgetLedgerV2>, hosted: u32, local: u32) -> Result<Arc<Self>, String> {
        if !(1..=32).contains(&hosted) || !(1..=32).contains(&local) {
            return Err("Invalid subagent tree scheduler limits.".to_owned());
        }
        Ok(Arc::new(Self {
            ledger,
            hosted_limit: hosted,
            local_limit: local,
            inner: Mutex::new(SchedulerInner {
                active_hosted: 0,
                active_local: 0,
                queue: Vec::new(),
                entries: HashMap::new(),
                sequence: 0,
                abort_reason: None,
            }),
            signal: tokio_util::sync::CancellationToken::new(),
        }))
    }

    pub fn ledger(&self) -> &Arc<SubagentTreeBudgetLedgerV2> {
        &self.ledger
    }

    /// The scheduler's abort signal (TS `controller.signal`).
    pub fn signal(&self) -> tokio_util::sync::CancellationToken {
        self.signal.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SchedulerInner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn limit(&self, lane: SubagentDeploymentLane) -> u32 {
        match lane {
            SubagentDeploymentLane::Hosted => self.hosted_limit,
            SubagentDeploymentLane::Local => self.local_limit,
        }
    }

    fn validate_tasks(inner: &SchedulerInner, tasks: &[SubagentTreeSchedulerTaskV2]) -> Result<(), String> {
        if tasks.is_empty() || tasks.len() > 32 {
            return Err("Invalid subagent tree task batch.".to_owned());
        }
        let mut seen = HashSet::new();
        for task in tasks {
            let id = task.node.identity.run_id.as_str();
            if inner.entries.contains_key(id) || !seen.insert(id) {
                return Err("Invalid or duplicate subagent tree scheduler task.".to_owned());
            }
        }
        Ok(())
    }

    fn create_entries(
        inner: &mut SchedulerInner,
        tasks: Vec<SubagentTreeSchedulerTaskV2>,
    ) -> (Vec<String>, SettleReceivers) {
        let mut ids = Vec::with_capacity(tasks.len());
        let mut receivers = Vec::with_capacity(tasks.len());
        for task in tasks {
            let (tx, rx) = tokio::sync::oneshot::channel();
            inner.sequence += 1;
            let id = task.node.identity.run_id.clone();
            inner.entries.insert(
                id.clone(),
                SchedulerEntry {
                    node: task.node,
                    deployment: task.deployment,
                    sequence: inner.sequence,
                    state: SchedulerState::Queued,
                    holds_capacity: false,
                    delegating: false,
                    cancelled_result: task.cancelled_result,
                    execute: Some(task.execute),
                    done: Some(tx),
                },
            );
            ids.push(id);
            receivers.push(rx);
        }
        (ids, receivers)
    }

    fn dispatch(self: &Arc<Self>) {
        let mut to_start: Vec<(String, SubagentTreeExecuteFn)> = Vec::new();
        {
            let mut inner = self.lock();
            if inner.abort_reason.is_some() {
                return;
            }
            let mut index = 0;
            while index < inner.queue.len() {
                let run_id = inner.queue[index].run_id.clone();
                let Some(lane) = inner.entries.get(&run_id).map(|e| e.deployment) else {
                    inner.queue.remove(index);
                    continue;
                };
                if *inner.active_mut(lane) >= self.limit(lane) {
                    index += 1;
                    continue;
                }
                let mut item = inner.queue.remove(index);
                if let Err(reason) = self.ledger.mark_active(&run_id) {
                    self.ledger.mark_terminal(&run_id);
                    if let Some(entry) = inner.entries.get_mut(&run_id) {
                        entry.state = SchedulerState::Settled;
                        if !item.resume {
                            entry.settle(Err(reason.clone()));
                        }
                    }
                    if let Some(tx) = item.resume_tx.take() {
                        drop(tx.send(Err(reason)));
                    }
                    continue;
                }
                *inner.active_mut(lane) += 1;
                let Some(entry) = inner.entries.get_mut(&run_id) else { continue };
                entry.holds_capacity = true;
                entry.state = SchedulerState::Running;
                if item.resume {
                    if let Some(tx) = item.resume_tx.take() {
                        drop(tx.send(Ok(())));
                    }
                } else if let Some(execute) = entry.execute.take() {
                    to_start.push((run_id, execute));
                }
            }
        }
        for (run_id, execute) in to_start {
            let scheduler = Arc::clone(self);
            tokio::spawn(async move { scheduler.execute(run_id, execute).await });
        }
    }

    async fn execute(self: Arc<Self>, run_id: String, execute: SubagentTreeExecuteFn) {
        let node = match self.lock().entries.get(&run_id) {
            Some(entry) => entry.node.clone(),
            None => return,
        };
        let lease = SubagentTreeExecutionLeaseV2 {
            node,
            signal: self.signal.clone(),
            scheduler: Arc::clone(&self),
            run_id: run_id.clone(),
        };
        let mut result = execute(lease).await;
        if result.is_ok()
            && let Some(reason) = self.lock().abort_reason.clone()
        {
            result = Err(reason);
        }
        {
            let mut inner = self.lock();
            if let Some(entry) = inner.entries.get_mut(&run_id) {
                entry.settle(result);
                let release = entry.holds_capacity.then_some(entry.deployment);
                entry.holds_capacity = false;
                entry.state = SchedulerState::Settled;
                if let Some(lane) = release {
                    let active = inner.active_mut(lane);
                    *active = active.saturating_sub(1);
                }
            }
            self.ledger.mark_terminal(&run_id);
        }
        self.dispatch();
    }

    #[allow(clippy::type_complexity)]
    fn run_descendants(
        self: &Arc<Self>,
        parent_run_id: &str,
        tasks: Vec<SubagentTreeSchedulerTaskV2>,
    ) -> Result<
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<SubagentTreeTaskValue>, String>> + Send>>,
        String,
    > {
        let receivers = {
            let mut inner = self.lock();
            let parent = inner
                .entries
                .get(parent_run_id)
                .ok_or_else(|| "A subagent may wait on only one descendant batch at a time.".to_owned())?;
            if parent.state != SchedulerState::Running || !parent.holds_capacity || parent.delegating {
                return Err("A subagent may wait on only one descendant batch at a time.".to_owned());
            }
            if let Some(reason) = inner.abort_reason.clone() {
                return Err(reason);
            }
            Self::validate_tasks(&inner, &tasks)?;
            let nodes: Vec<SubagentTreeNodeV2> = tasks.iter().map(|t| t.node.clone()).collect();
            self.ledger.reserve_descendants_and_suspend_parent(parent_run_id, &nodes)?;
            let (ids, receivers) = Self::create_entries(&mut inner, tasks);
            if let Some(parent) = inner.entries.get_mut(parent_run_id) {
                parent.delegating = true;
                parent.state = SchedulerState::Waiting;
                parent.holds_capacity = false;
                let lane = parent.deployment;
                let active = inner.active_mut(lane);
                *active = active.saturating_sub(1);
            }
            for run_id in ids {
                inner.queue.push(DispatchItem { run_id, resume: false, resume_tx: None });
            }
            receivers
        };
        self.dispatch();
        let scheduler = Arc::clone(self);
        let parent_run_id = parent_run_id.to_owned();
        Ok(Box::pin(async move { scheduler.settle_descendants(parent_run_id, receivers).await }))
    }

    async fn settle_descendants(
        self: Arc<Self>,
        parent_run_id: String,
        receivers: SettleReceivers,
    ) -> Result<Vec<SubagentTreeTaskValue>, String> {
        let mut settled = Vec::with_capacity(receivers.len());
        for rx in receivers {
            settled.push(rx.await.unwrap_or_else(|_| Err(SUBAGENT_TREE_CANCELLED.to_owned())));
        }
        let aborted = self.lock().abort_reason.clone();
        if let Some(reason) = aborted {
            self.ledger.mark_terminal(&parent_run_id);
            if let Some(parent) = self.lock().entries.get_mut(&parent_run_id) {
                parent.delegating = false;
            }
            return Err(reason);
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.lock().queue.push(DispatchItem { run_id: parent_run_id.clone(), resume: true, resume_tx: Some(tx) });
        self.dispatch();
        rx.await.unwrap_or_else(|_| Err(SUBAGENT_TREE_CANCELLED.to_owned()))?;
        if let Some(parent) = self.lock().entries.get_mut(&parent_run_id) {
            parent.delegating = false;
        }
        let mut values = Vec::with_capacity(settled.len());
        for result in settled {
            values.push(result.map_err(|e| if e.is_empty() { "A subagent descendant failed.".to_owned() } else { e })?);
        }
        Ok(values)
    }

    /// TS `scheduler.run(tasks)`: reserves the launches, dispatches, and settles every task;
    /// the first failure (in request order) is the error.
    pub async fn run(
        self: &Arc<Self>,
        tasks: Vec<SubagentTreeSchedulerTaskV2>,
    ) -> Result<Vec<SubagentTreeTaskValue>, String> {
        let receivers = {
            let mut inner = self.lock();
            if let Some(reason) = inner.abort_reason.clone() {
                return Err(reason);
            }
            Self::validate_tasks(&inner, &tasks)?;
            let ids: Vec<String> = tasks.iter().map(|t| t.node.identity.run_id.clone()).collect();
            let depth = tasks.iter().map(|t| t.node.identity.depth).max().unwrap_or(1);
            self.ledger.reserve_batch(&ids, depth)?;
            let (ids, receivers) = Self::create_entries(&mut inner, tasks);
            for run_id in ids {
                inner.queue.push(DispatchItem { run_id, resume: false, resume_tx: None });
            }
            receivers
        };
        self.dispatch();
        let mut settled = Vec::with_capacity(receivers.len());
        for rx in receivers {
            settled.push(rx.await.unwrap_or_else(|_| Err(SUBAGENT_TREE_CANCELLED.to_owned())));
        }
        settled.into_iter().collect()
    }

    /// [`Self::run`] for callers that run each body themselves (TS `scheduler.run(tasks)` with an
    /// `execute(lease)` that is the caller's own child path). Validation and the atomic ledger
    /// reservation happen synchronously (`Err` = refused batch, nothing reserved); each admission
    /// resolves when the scheduler dispatches its run under the per-deployment limits.
    pub fn admit(
        self: &Arc<Self>,
        tasks: Vec<(SubagentTreeNodeV2, SubagentDeploymentLane)>,
    ) -> Result<Vec<SubagentTreeAdmissionV2>, String> {
        let (gated, admissions) = gate_tasks(tasks);
        {
            let mut inner = self.lock();
            if let Some(reason) = inner.abort_reason.clone() {
                return Err(reason);
            }
            Self::validate_tasks(&inner, &gated)?;
            let ids: Vec<String> = gated.iter().map(|t| t.node.identity.run_id.clone()).collect();
            let depth = gated.iter().map(|t| t.node.identity.depth).max().unwrap_or(1);
            self.ledger.reserve_batch(&ids, depth)?;
            let (ids, _receivers) = Self::create_entries(&mut inner, gated);
            for run_id in ids {
                inner.queue.push(DispatchItem { run_id, resume: false, resume_tx: None });
            }
        }
        self.dispatch();
        Ok(admissions)
    }

    /// TS `cancelRun(runId, reason)`: removes one exact queued run without touching its siblings.
    pub fn cancel_run(self: &Arc<Self>, run_id: &str, reason: Option<&str>) -> bool {
        {
            let mut inner = self.lock();
            let Some(entry) = inner.entries.get(run_id) else { return false };
            if entry.state != SchedulerState::Queued {
                return false;
            }
            inner.queue.retain(|item| item.run_id != run_id || item.resume);
            self.ledger.mark_terminal(run_id);
            let Some(entry) = inner.entries.get_mut(run_id) else { return false };
            entry.state = SchedulerState::Settled;
            entry.execute = None;
            let result = match entry.cancelled_result.clone() {
                Some(value) => Ok(value),
                None => Err(reason.unwrap_or("Subagent run cancelled.").to_owned()),
            };
            entry.settle(result);
        }
        self.dispatch();
        true
    }

    /// TS `cancel(reason)`: aborts the tree. Queued work is removed and settles with `reason`;
    /// running entries keep their ownership until their own execute path settles.
    pub fn cancel(&self, reason: Option<&str>) {
        let reason = reason.unwrap_or(SUBAGENT_TREE_CANCELLED).to_owned();
        let mut inner = self.lock();
        if inner.abort_reason.is_some() {
            return;
        }
        inner.abort_reason = Some(reason.clone());
        self.signal.cancel();
        let mut items: Vec<DispatchItem> = std::mem::take(&mut inner.queue).into_iter().collect();
        items.sort_by_key(|item| inner.entries.get(&item.run_id).map_or(0, |e| e.sequence));
        for mut item in items {
            if let Some(tx) = item.resume_tx.take() {
                drop(tx.send(Err(reason.clone())));
            }
            let Some(entry) = inner.entries.get_mut(&item.run_id) else { continue };
            if item.resume || entry.state != SchedulerState::Queued {
                continue;
            }
            entry.execute = None;
            entry.settle(Err(reason.clone()));
            entry.state = SchedulerState::Settled;
            self.ledger.mark_terminal(&item.run_id);
        }
    }
}

/// TS `logicalToolCeiling(authority)`: the sorted logical tool names an authority may reach
/// (`mcp:<sha256(serverId \0 toolName)>` per MCP tool).
pub fn subagent_logical_tool_ceiling_v2(authority: &crate::authority_v2::SubagentAuthorityV2) -> Vec<String> {
    use sha2::{Digest, Sha256};
    let caps = &authority.capabilities;
    let mut names: Vec<String> = [
        (caps.workspace_read, "workspace_read"),
        (caps.workspace_write, "workspace_write"),
        (caps.shell, "shell"),
        (caps.web, "web"),
        (caps.delegation, "delegate"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, n)| n.to_owned())
    .collect();
    for scope in &caps.mcp {
        for tool in &scope.tools {
            let mut h = Sha256::new();
            h.update(scope.server_id.as_bytes());
            h.update(b"\0");
            h.update(tool.tool_name().as_bytes());
            let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
            names.push(format!("mcp:{hex}"));
        }
    }
    names.sort();
    names
}

/// TS `unionCapabilities(authorities)`: every flag any authority holds, and each MCP scope
/// (`serverId` + `connectionFingerprint`) with the union of its tools.
pub fn union_subagent_capabilities_v2(
    authorities: &[&crate::authority_v2::SubagentAuthorityV2],
) -> SubagentCapabilitySetV2 {
    let mut mcp: Vec<crate::authority_v2::SubagentMcpScopeV2> = Vec::new();
    for authority in authorities {
        for scope in &authority.capabilities.mcp {
            if let Some(existing) = mcp
                .iter_mut()
                .find(|s| s.server_id == scope.server_id && s.connection_fingerprint == scope.connection_fingerprint)
            {
                for tool in &scope.tools {
                    if !existing.tools.contains(tool) {
                        existing.tools.push(tool.clone());
                    }
                }
            } else {
                mcp.push(scope.clone());
            }
        }
    }
    SubagentCapabilitySetV2 {
        workspace_read: authorities.iter().any(|a| a.capabilities.workspace_read),
        workspace_write: authorities.iter().any(|a| a.capabilities.workspace_write),
        shell: authorities.iter().any(|a| a.capabilities.shell),
        web: authorities.iter().any(|a| a.capabilities.web),
        delegation: authorities.iter().any(|a| a.capabilities.delegation),
        mcp,
    }
}

/// TS the foreground V2 batch's shared tree: every prepared depth-1 foreground authority must
/// share one exact root (tree, generation, chat, workspace, owner document, context revision;
/// the workspace revision too unless the run has its own isolated worktree). Returns the
/// descendant node per authority, in order.
pub fn create_foreground_subagent_tree_v2(
    authorities: &[(&crate::authority_v2::SubagentAuthorityV2, bool)],
    context_window: Option<u64>,
) -> Result<Vec<SubagentTreeNodeV2>, String> {
    let Some(&(first, _)) = authorities.first() else {
        return Ok(Vec::new());
    };
    let first_shared_revision =
        authorities.iter().find(|(_, isolated)| !isolated).map(|(a, _)| a.workspace_revision.as_str());
    let mismatch = authorities.iter().any(|&(a, isolated)| {
        a.tree_root_id != first.tree_root_id
            || a.generation_id != first.generation_id
            || a.chat_id != first.chat_id
            || a.workspace_id != first.workspace_id
            || (!isolated && first_shared_revision.is_some_and(|rev| a.workspace_revision != rev))
            || a.owner_document_id != first.owner_document_id
            || a.context_revision != first.context_revision
            || a.execution != SubagentExecutionModeV2::Foreground
            || a.depth != 1
    });
    if mismatch {
        return Err("Prepared subagent tree ceilings do not share one exact root.".to_owned());
    }
    let all: Vec<&crate::authority_v2::SubagentAuthorityV2> = authorities.iter().map(|(a, _)| *a).collect();
    let mut tool_names: Vec<String> = all.iter().flat_map(|a| subagent_logical_tool_ceiling_v2(a)).collect();
    tool_names.sort();
    tool_names.dedup();
    let root = create_subagent_tree_root_v2(
        first.tree_root_id.clone(),
        first.tree_root_id.clone(),
        SubagentTreeFixedCeilingV2 {
            workspace: SubagentTreeWorkspaceCeilingV2 {
                generation_id: first.generation_id.clone(),
                chat_id: first.chat_id.clone(),
                workspace_id: first.workspace_id.clone(),
                workspace_revision: first.workspace_revision.clone(),
                owner_document_id: first.owner_document_id.clone(),
            },
            // Siblings may run different approved models; each child's exact runtime is bound
            // in its own authority, not in this shared root.
            runtime: SubagentTreeRuntimeCeilingV2 {
                provider_fingerprint: first.provider_fingerprint.clone(),
                model_fingerprint: first.model_fingerprint.clone(),
                execution: first.execution,
                thinking_level: first.thinking_level.clone(),
            },
            context: SubagentTreeContextCeilingV2 {
                mode: first.context,
                revision: first.context_revision.clone(),
                max_input_tokens: context_window.unwrap_or(1_000_000).max(1),
            },
        },
        union_subagent_capabilities_v2(&all),
        tool_names,
    )?;
    all.iter()
        .map(|a| {
            create_subagent_tree_descendant_v2(
                &root,
                a.run_id.clone(),
                a.capabilities.clone(),
                subagent_logical_tool_ceiling_v2(a),
            )
        })
        .collect()
}
