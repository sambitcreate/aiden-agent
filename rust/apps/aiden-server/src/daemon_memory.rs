//! Durable memory for `aiden serve` chats (`packages/cli/src/extensions/memory.ts`): the shared
//! store the desktop also opens, the tools one turn is offered, and the person's approval every
//! write needs whatever the workspace's access is.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use aiden_agent_core::AgentTool;
use aiden_approvals::coordinator::ApprovalOutcome;
use aiden_core::{EnvSnapshot, SystemClock};
use aiden_json::{Object, Value};
use aiden_memory::context::{
    FORGET_MEMORY_TOOL_NAME, MemoryApproval, MemoryApprovalAnswer, MemoryChatMessage, MemoryRemoval,
    REMEMBER_MEMORY_TOOL_NAME, authorize_memory_proposal, authorize_memory_removal, memory_provenance_for_generation,
    memory_tools,
};
use aiden_memory::shared::{
    canonical_workspace_path, legacy_cli_workspace_scope_id, shared_memory_root, shared_workspace_scope_id,
};
use aiden_memory::store::{MEMORY_DATABASE_FILENAME, MemoryFact, MemoryProvenance};
use aiden_memory::writer::{MemoryImportSource, MemoryScope, MemoryStore};

use crate::daemon_turns::{DaemonTurnStartParams, load_cli_workspaces, memory_enabled_for};

type EnabledCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// Whether `name` changes durable memory.
pub(crate) fn is_memory_write_tool(name: &str) -> bool {
    matches!(name, REMEMBER_MEMORY_TOOL_NAME | FORGET_MEMORY_TOOL_NAME)
}

/// The turn's own stored user message: the chat's last message, found by the id it was saved under
/// or by its text.
pub(crate) fn stored_turn_message<'a>(chat: &'a Object, params: &DaemonTurnStartParams) -> Option<&'a Object> {
    chat.get("messages")?.as_array()?.last()?.as_object().filter(|message| {
        let field = |key: &str| message.get(key).and_then(Value::as_str);
        let saved_as = params.message_id.as_deref().is_some_and(|id| field("id") == Some(id));
        field("role") == Some("user") && (saved_as || field("content") == Some(params.text.as_str()))
    })
}

/// The shared memory database (`sharedMemoryRoot`), absorbing the CLI's own older one on first open.
/// Fails only for a relative `AIDEN_CONFIG_DIR`, which leaves the chat without memory.
pub(crate) fn memory_store(agent_dir: &Path, workspace_root: &Path, env: &EnvSnapshot) -> Result<MemoryStore, String> {
    let vars: BTreeMap<String, String> = env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let home = env.get("HOME").filter(|home| !home.is_empty()).unwrap_or(".");
    let root = shared_memory_root(Some(agent_dir), Path::new(home), &vars)?;
    let store = MemoryStore::new(root, Arc::new(SystemClock::new()));
    let file = agent_dir.join("memory").join(MEMORY_DATABASE_FILENAME);
    if !file.exists() {
        return Ok(store);
    }
    // `legacyWorkspaceScopeIdMap`: every registered folder, not only this turn's.
    let mut scope_ids = BTreeMap::new();
    let registered = load_cli_workspaces(agent_dir).unwrap_or_default();
    for folder in std::iter::once(workspace_root).chain(registered.iter().map(|w| Path::new(&w.folder_path))) {
        let target = shared_workspace_scope_id(folder);
        for path in [folder, &canonical_workspace_path(folder)] {
            scope_ids.entry(legacy_cli_workspace_scope_id(path)).or_insert_with(|| target.clone());
        }
    }
    Ok(store.with_imports(vec![MemoryImportSource { file, scope_ids }]))
}

/// The facts every chat of the workspace is told, with their scope. `None` while memory is off, and
/// before a first fact is saved: reading must not create the database.
pub(crate) fn always_on_facts(
    agent_dir: &Path,
    workspace_root: &Path,
    env: &EnvSnapshot,
) -> Option<(MemoryScope, Vec<MemoryFact>)> {
    if !memory_enabled_for(agent_dir, Some(workspace_root)).unwrap_or(false) {
        return None;
    }
    let store = memory_store(agent_dir, workspace_root, env).ok()?;
    if !store.file().exists() && !agent_dir.join("memory").join(MEMORY_DATABASE_FILENAME).exists() {
        return None;
    }
    let scope = MemoryScope::workspace(shared_workspace_scope_id(workspace_root));
    let facts = store.always_on(&scope, 6).ok()?;
    Some((scope, facts))
}

/// The memory tools one turn is offered.
pub(crate) struct TurnMemory {
    /// `recall_memory`, then the write tools when someone can approve them.
    pub(crate) tools: Vec<Arc<dyn AgentTool>>,
    /// The gate in front of the write tools; absent when they are not offered.
    pub(crate) writes: Option<MemoryWriteGate>,
}

impl TurnMemory {
    /// Where a proposal of this turn comes from, or `None` for a recall-only turn: one nobody can
    /// approve on, or one without its own stored user message.
    pub(crate) fn provenance(
        chat: &Object,
        params: &DaemonTurnStartParams,
        stream_id: &str,
        can_approve: bool,
    ) -> Option<MemoryProvenance> {
        let id = stored_turn_message(chat, params)?.get("id")?.as_str()?;
        let anchor = MemoryChatMessage { id: id.to_owned(), role: "user".to_owned(), ..MemoryChatMessage::default() };
        let turn_id = params.turn_id.as_deref().unwrap_or(stream_id);
        memory_provenance_for_generation(&params.chat_id, &[anchor], Some(turn_id), can_approve, Some(id))
    }

    /// The workspace's memory, or `None` while memory is off or has no usable location (the store is
    /// then never opened).
    pub(crate) fn open(
        agent_dir: &Path,
        workspace_root: &Path,
        env: &EnvSnapshot,
        provenance: Option<MemoryProvenance>,
    ) -> Option<Self> {
        let (dir, folder) = (agent_dir.to_path_buf(), workspace_root.to_path_buf());
        // Read again before every call; settings that cannot be read turn memory off.
        let enabled: EnabledCheck = Arc::new(move || memory_enabled_for(&dir, Some(&folder)).unwrap_or(false));
        if !enabled() {
            return None;
        }
        let store = Arc::new(memory_store(agent_dir, workspace_root, env).ok()?);
        let scope = MemoryScope::workspace(shared_workspace_scope_id(workspace_root));
        let tools = memory_tools(store.clone(), scope.clone(), provenance.clone(), Some(enabled.clone()));
        let writes = provenance.map(|provenance| MemoryWriteGate { store, scope, provenance, enabled });
        Some(Self { tools, writes })
    }
}

/// Decides one memory write: what the person is shown, and whether their answer lets it run.
#[derive(Clone)]
pub(crate) struct MemoryWriteGate {
    store: Arc<MemoryStore>,
    scope: MemoryScope,
    provenance: MemoryProvenance,
    enabled: EnabledCheck,
}

impl MemoryWriteGate {
    /// The exact card text for this call. Without an `outcome`, an error means the call is refused
    /// with no card; with the card's `outcome`, it is the reason the write must not run.
    pub(crate) async fn review(
        &self,
        tool_name: &str,
        args: &Value,
        outcome: Option<ApprovalOutcome>,
    ) -> Result<String, String> {
        let (gate, tool_name, args) = (self.clone(), tool_name.to_owned(), args.clone());
        // Resolving a fact reads the database, which can wait for another process's lock.
        tokio::task::spawn_blocking(move || gate.review_blocking(&tool_name, &args, outcome))
            .await
            .map_err(|e| e.to_string())?
    }

    fn review_blocking(
        &self,
        tool_name: &str,
        args: &Value,
        outcome: Option<ApprovalOutcome>,
    ) -> Result<String, String> {
        let context = Some((&self.scope, &self.provenance));
        let mut shown = None;
        let request = |summary: &str| {
            shown = Some(summary.to_owned());
            match outcome {
                Some(ApprovalOutcome::Allowed) => MemoryApprovalAnswer::Allowed,
                Some(ApprovalOutcome::Denied) => MemoryApprovalAnswer::Denied,
                Some(ApprovalOutcome::Detached) => MemoryApprovalAnswer::Detached,
                Some(ApprovalOutcome::Unavailable) => MemoryApprovalAnswer::Unavailable,
                Some(ApprovalOutcome::Cancelled) | None => MemoryApprovalAnswer::Cancelled,
            }
        };
        let refusal = if tool_name == FORGET_MEMORY_TOOL_NAME {
            let resolve = |scope: &MemoryScope, id: &str| self.active_fact_text(scope, id);
            match authorize_memory_removal(args, context, resolve, request, false) {
                MemoryRemoval::Allowed => None,
                MemoryRemoval::Denied { reason } => Some(reason),
            }
        } else {
            match authorize_memory_proposal(args, context, request, false, self.store.clock_now()) {
                MemoryApproval::Allowed { .. } => None,
                MemoryApproval::Denied { reason } => Some(reason),
            }
        };
        match (refusal, shown) {
            (None, Some(summary)) => Ok(summary),
            // Nobody has answered yet: the summary is what the card will show.
            (Some(_), Some(summary)) if outcome.is_none() => Ok(summary),
            (Some(reason), _) => Err(reason),
            (None, None) => Err("The memory request could not be shown for approval.".to_owned()),
        }
    }

    fn active_fact_text(&self, scope: &MemoryScope, fact_id: &str) -> Option<String> {
        if !(self.enabled)() {
            return None;
        }
        let now = self.store.clock_now();
        self.store
            .list(scope)
            .ok()?
            .into_iter()
            .find(|fact| fact.id == fact_id && fact.state == "active" && fact.expires_at.is_none_or(|at| at > now))
            .map(|fact| fact.text)
    }
}
