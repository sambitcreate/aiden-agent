//! Settings → Memory facts (`main/services/workspace-memory-facts.ts`): what Aiden remembers in
//! one workspace and the permanent delete behind each fact.

use std::collections::BTreeMap;
use std::sync::Arc;

use aiden_json::Value;

use crate::context::{DEFAULT_CHAT_WORKSPACE_ID, persisted_chat_workspace_id};
use crate::shared::shared_workspace_scope_id;
use crate::store::safe_id;
use crate::writer::{MemoryScope, MemoryStore};

/// One listed fact (`WorkspaceMemoryFactView`).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceMemoryFactView {
    /// Fact id.
    pub id: String,
    /// The fact text.
    pub text: String,
    /// Always included in that workspace's chats, rather than recalled when relevant.
    pub always_on: bool,
    /// Who saved it: the person, or Aiden.
    pub saved_by: String,
    /// Last change (epoch ms).
    pub updated_at: i64,
    /// Expiry (epoch ms).
    pub expires_at: Option<i64>,
}

/// A workspace record as the facts page reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryWorkspaceRecord {
    /// Workspace id.
    pub id: String,
    /// The workspace folder, when it has one.
    pub folder_path: Option<std::path::PathBuf>,
    /// A No workspace chat's hidden folder record.
    pub no_workspace: bool,
}

/// What the page needs: the workspace registry, the store and a clock.
#[derive(Clone)]
pub struct WorkspaceMemoryFacts {
    workspaces: BTreeMap<String, MemoryWorkspaceRecord>,
    store: Arc<MemoryStore>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

fn require_id(value: &Value, label: &str) -> Result<String, String> {
    let Some(value) = value.as_str() else { return Err(format!("Invalid {label}.")) };
    safe_id(value, "scope").map_err(|_| format!("Invalid {label}."))?;
    Ok(value.to_owned())
}

impl WorkspaceMemoryFacts {
    /// The facts reader over `workspaces` and `store`.
    pub fn new(
        workspaces: impl IntoIterator<Item = MemoryWorkspaceRecord>,
        store: Arc<MemoryStore>,
        now: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            workspaces: workspaces.into_iter().map(|workspace| (workspace.id.clone(), workspace)).collect(),
            store,
            now: Arc::new(now),
        }
    }

    fn scope_for(&self, workspace_id: &Value) -> Result<MemoryScope, String> {
        let id = require_id(workspace_id, "workspace")?;
        let workspace = self.workspaces.get(&id).ok_or_else(|| "This workspace no longer exists.".to_owned())?;
        if workspace.no_workspace {
            return Ok(MemoryScope::workspace(DEFAULT_CHAT_WORKSPACE_ID));
        }
        Ok(MemoryScope::workspace(match &workspace.folder_path {
            Some(folder) => shared_workspace_scope_id(folder),
            None => persisted_chat_workspace_id(Some(&workspace.id)).to_owned(),
        }))
    }

    /// Active, unexpired, unarchived facts, newest first. Replaced versions are not shown.
    pub fn list(&self, workspace_id: &Value) -> Result<Vec<WorkspaceMemoryFactView>, String> {
        self.list_at(workspace_id, (self.now)())
    }

    fn list_at(&self, workspace_id: &Value, now: i64) -> Result<Vec<WorkspaceMemoryFactView>, String> {
        let scope = self.scope_for(workspace_id)?;
        let mut facts = self
            .store
            .list(&scope)
            .map_err(|error| error.to_string())?
            .into_iter()
            .filter(|fact| {
                fact.state == "active"
                    && fact.archived_at.is_none()
                    && fact.expires_at.is_none_or(|expires| expires > now)
            })
            .map(|fact| WorkspaceMemoryFactView {
                id: fact.id,
                text: fact.text,
                always_on: fact.always_on,
                saved_by: if matches!(fact.provenance, crate::store::MemoryProvenance::UserEdit { .. }) {
                    "you".to_owned()
                } else {
                    "aiden".to_owned()
                },
                updated_at: fact.updated_at,
                expires_at: fact.expires_at,
            })
            .collect::<Vec<_>>();
        facts.sort_by_key(|fact| std::cmp::Reverse(fact.updated_at));
        Ok(facts)
    }

    /// Delete one fact for good. Returns false when it was already gone.
    pub fn remove(&self, workspace_id: &Value, fact_id: &Value) -> Result<bool, String> {
        let scope = self.scope_for(workspace_id)?;
        let fact_id = require_id(fact_id, "memory")?;
        self.store.remove(&scope, &fact_id).map_err(|error| error.to_string())
    }
}
