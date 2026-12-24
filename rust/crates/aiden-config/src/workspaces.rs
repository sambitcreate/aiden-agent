//! Workspaces in the local `config.json` (`config-store-core.ts:148-300,1622-1680` and
//! `workspace-application-service.ts:150-260`), for the v0.1 workspace picker and "Add
//! workspace" menu (master plan D26). Analytics (`workspace_added`) is the caller's to report
//! through the registry.

use std::path::Path;

use aiden_fs::StoreError;
use aiden_json::{Object, Value};
use aiden_shared::js;

use crate::guards::{
    canonical_skill_identity, is_absolute_path, is_provisioned_worktree_file, is_worktree_index, normalize_off_list,
};
use crate::stores::PortableConfigStores;

/// The default workspace's id.
pub const DEFAULT_WORKSPACE_ID: &str = "default";
/// `ASSISTANT_WORKSPACE_ID`, reserved.
pub const ASSISTANT_WORKSPACE_ID: &str = "assistant";

/// Errors with the TS copy.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    /// The store refused or failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The profile needs a migration this build does not run.
    #[error("Config migration is deferred; fix ~/.aiden/config.json and restart before changing settings.")]
    ReadOnly,
    /// `"assistant" is reserved and cannot be a workspace id.`
    #[error("\"{ASSISTANT_WORKSPACE_ID}\" is reserved and cannot be a workspace id.")]
    Reserved,
    /// `Choose a folder for this workspace.`
    #[error("Choose a folder for this workspace.")]
    NotAFolder,
    /// `That folder is already registered as an Aiden workspace.`
    #[error("That folder is already registered as an Aiden workspace.")]
    AlreadyRegistered,
}

/// `defaultWorkspace()`.
pub fn default_workspace(now_ms: i64) -> Value {
    aiden_json::json!({
        "id": DEFAULT_WORKSPACE_ID,
        "name": "Workspace",
        "permission": "ask",
        "createdAt": now_ms as f64,
        "updatedAt": now_ms as f64,
    })
}

fn managed_worktree(value: &Value) -> Option<Value> {
    let m = value.as_object()?;
    let abs = |k: &str| m.get(k).is_some_and(is_absolute_path);
    let ok = abs("repositoryPath")
        && abs("worktreePath")
        && m.get("branch").and_then(Value::as_str).is_some()
        && m.get("createdFromHead").and_then(Value::as_str).is_some()
        && m.get("worktreeGitDir").is_none_or(is_absolute_path);
    if !ok {
        return None;
    }
    let mut out = Object::new();
    // The root project's id, whose Block and Ask rules also answer here.
    if let Some(source) = m.get("sourceWorkspaceId").filter(|v| v.as_str().is_some_and(|id| !js::trim(id).is_empty())) {
        out.insert("sourceWorkspaceId", source.clone());
    }
    for key in ["repositoryPath", "worktreePath", "branch"] {
        out.insert(key, m.get(key)?.clone());
    }
    for key in ["worktreeGitDir", "ownershipToken"] {
        if let Some(v) = m.get(key).filter(|v| v.as_str().is_some()) {
            out.insert(key, v.clone());
        }
    }
    for key in ["worktreeDevice", "worktreeInode"] {
        if let Some(v) = m.get(key).filter(|v| is_worktree_index(v)) {
            out.insert(key, v.clone());
        }
    }
    out.insert("createdFromHead", m.get("createdFromHead")?.clone());
    if let Some(files) = m.get("provisionedFiles").and_then(Value::as_array) {
        let kept: Vec<Value> = files.iter().filter(|f| is_provisioned_worktree_file(f)).take(4_096).cloned().collect();
        out.insert("provisionedFiles", Value::Array(kept));
    }
    Some(Value::Object(out))
}

/// `normalizeWorkspace`, keeping JavaScript's key order.
pub fn normalize_workspace(workspace: &Value) -> Value {
    let mut w = workspace.as_object().cloned().unwrap_or_default();
    let scratch = w.remove("scratch");
    let no_workspace = w.remove("noWorkspace");
    let disabled_skills = w.remove("disabledSkills");
    let disabled_mcp = w.remove("disabledMcpServerIds");
    let approval_mode = w.remove("approvalMode");
    let mac_grants = w.remove("macGrants");
    let source = w.clone();
    let mut out = w;
    if scratch == Some(Value::Bool(true)) {
        out.insert("scratch", true.into());
    }
    let no_workspace = no_workspace == Some(Value::Bool(true));
    if no_workspace {
        out.insert("noWorkspace", true.into());
    }
    let name = source.get("name").and_then(Value::as_str).map(js::trim).unwrap_or_default();
    out.insert("name", if name.is_empty() { "Workspace".into() } else { name.into() });
    let permission = source.get("permission").and_then(Value::as_str).filter(|p| ["full", "ask", "none"].contains(p));
    out.insert("permission", permission.unwrap_or("ask").into());
    if let Some(mode) = approval_mode.filter(|m| matches!(m.as_str(), Some("auto" | "ask" | "never"))) {
        out.insert("approvalMode", mode);
    }
    if let Some(grants) = mac_grants.as_ref().and_then(Value::as_object) {
        let mut kept = Object::new();
        for kind in ["shell", "files", "computer-use"] {
            if grants.get(kind) == Some(&Value::Bool(true)) {
                kept.insert(kind, true.into());
            }
        }
        if !kept.is_empty() {
            out.insert("macGrants", Value::Object(kept));
        }
    }
    if !no_workspace {
        let canonical = |s: &str| canonical_skill_identity(s);
        if let Some(list) = normalize_off_list(disabled_skills.as_ref(), Some(&canonical)) {
            out.insert("disabledSkills", Value::Array(list.into_iter().map(Value::from).collect()));
        }
        if let Some(list) = normalize_off_list(disabled_mcp.as_ref(), None) {
            out.insert("disabledMcpServerIds", Value::Array(list.into_iter().map(Value::from).collect()));
        }
    }
    match source.get("managedWorktree").and_then(managed_worktree) {
        Some(m) => {
            out.insert("managedWorktree", m);
        }
        None => {
            out.remove("managedWorktree");
        }
    }
    if !source.get("folderPath").is_some_and(is_absolute_path) {
        out.remove("folderPath");
    }
    Value::Object(out)
}

/// Revalidates the stored workspace inside the mutation (`assertCurrent`).
pub type AssertCurrent<'a> = &'a dyn Fn(Option<&Value>) -> Result<(), StoreError>;

fn workspaces_of(local: &Value) -> Vec<Value> {
    local.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default()
}

impl PortableConfigStores {
    fn require_writable(&self) -> Result<(), WorkspaceError> {
        if self.writable() { Ok(()) } else { Err(WorkspaceError::ReadOnly) }
    }

    /// `listWorkspaces`.
    pub fn list_workspaces(&self) -> Result<Vec<Value>, StoreError> {
        Ok(workspaces_of(&self.local.load()?))
    }

    /// `getWorkspace`.
    pub fn get_workspace(&self, id: &str) -> Result<Option<Value>, StoreError> {
        Ok(self.list_workspaces()?.into_iter().find(|w| w.get("id").and_then(Value::as_str) == Some(id)))
    }

    /// The workspace part of `ensureSeeded`: never leave the app without a workspace.
    pub fn ensure_default_workspace(&self) -> Result<(), WorkspaceError> {
        self.require_writable()?;
        let now = self.now_ms();
        self.local.mutate(|config| {
            let empty = config.get("workspaces").and_then(Value::as_array).is_none_or(Vec::is_empty);
            if empty && let Some(o) = config.as_object_mut() {
                o.insert("workspaces", Value::Array(vec![default_workspace(now)]));
            }
            Ok(())
        })?;
        Ok(())
    }

    /// `saveWorkspace`: insert or merge by id; `assert_current` runs inside the mutation.
    pub fn save_workspace(
        &self,
        workspace: &Value,
        assert_current: Option<AssertCurrent<'_>>,
    ) -> Result<Value, WorkspaceError> {
        if workspace.get("id").and_then(Value::as_str) == Some(ASSISTANT_WORKSPACE_ID) {
            return Err(WorkspaceError::Reserved);
        }
        let mut stamped = workspace.as_object().cloned().unwrap_or_default();
        stamped.insert("updatedAt", Value::Number(self.now_ms() as f64));
        let next = normalize_workspace(&Value::Object(stamped));
        self.require_writable()?;
        let id = next.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let saved = self.local.mutate(|config| {
            let Some(list) = config.as_object_mut().and_then(|o| o.get_mut("workspaces")).and_then(Value::as_array_mut)
            else {
                return Err(StoreError::other("The local workspace list is unavailable."));
            };
            let index = list.iter().position(|w| w.get("id").and_then(Value::as_str) == Some(&id));
            if let Some(check) = assert_current {
                check(index.map(|i| &list[i]))?;
            }
            let Some(next_obj) = next.as_object() else { return Err(StoreError::other("Invalid workspace.")) };
            match index {
                Some(i) => {
                    let mut merged = list[i].as_object().cloned().unwrap_or_default();
                    for (k, v) in next_obj.iter() {
                        merged.insert(k.clone(), v.clone());
                    }
                    for key in ["disabledSkills", "disabledMcpServerIds", "approvalMode", "macGrants"] {
                        if !next_obj.contains_key(key) {
                            merged.remove(key);
                        }
                    }
                    list[i] = Value::Object(merged);
                    Ok(list[i].clone())
                }
                None => {
                    list.push(next.clone());
                    Ok(next.clone())
                }
            }
        })?;
        Ok(saved)
    }

    /// `removeWorkspace`.
    pub fn remove_workspace(&self, id: &str) -> Result<(), WorkspaceError> {
        self.require_writable()?;
        let now = self.now_ms();
        self.local.mutate(|config| {
            let mut list = workspaces_of(config);
            list.retain(|w| w.get("id").and_then(Value::as_str) != Some(id));
            if list.is_empty() {
                list.push(default_workspace(now));
            }
            if let Some(o) = config.as_object_mut() {
                o.insert("workspaces", Value::Array(list));
            }
            Ok(())
        })?;
        Ok(())
    }

    /// "New empty workspace" (`workspaceApplicationService.create`).
    pub fn create_workspace(
        &self,
        id: &str,
        name: Option<&str>,
        permission: Option<&str>,
    ) -> Result<Value, WorkspaceError> {
        let now = self.now_ms() as f64;
        let name = name.map(js::trim).filter(|n| !n.is_empty()).unwrap_or("Workspace");
        let permission = permission.filter(|p| ["full", "ask", "none"].contains(p)).unwrap_or("ask");
        let workspace =
            aiden_json::json!({ "id": id, "name": name, "permission": permission, "createdAt": now, "updatedAt": now });
        self.save_workspace(&workspace, None)
    }

    /// "Open folder as workspace…" (`createFromFolder`): the canonical folder must be a
    /// directory not already registered.
    pub fn add_folder_workspace(
        &self,
        id: &str,
        folder: &Path,
        name: Option<&str>,
        permission: &str,
    ) -> Result<Value, WorkspaceError> {
        let canonical = std::fs::canonicalize(folder).map_err(|e| StoreError::io(&e, "realpath", folder))?;
        if !std::fs::metadata(&canonical).map_err(|e| StoreError::io(&e, "stat", &canonical))?.is_dir() {
            return Err(WorkspaceError::NotAFolder);
        }
        let canonical_text = canonical.to_string_lossy().into_owned();
        if self.list_workspaces()?.iter().any(|w| w.get("folderPath").and_then(Value::as_str) == Some(&canonical_text))
        {
            return Err(WorkspaceError::AlreadyRegistered);
        }
        let now = self.now_ms() as f64;
        let base_name = canonical.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = name
            .map(js::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| if base_name.is_empty() { "Workspace".to_owned() } else { base_name });
        let workspace = aiden_json::json!({
            "id": id, "name": name, "folderPath": canonical_text, "permission": permission,
            "createdAt": now, "updatedAt": now,
        });
        self.save_workspace(&workspace, None)
    }
}
