//! `GET /models` and `GET /workspaces` projections over a profile (`aiden-remote-models.ts`,
//! `projectAidenRemoteWorkspace`). No path, key or folder ever reaches a projection.
//!
//! Shared by both hosts: `aiden-server` binds [`RemoteModels`] to its `ProviderBook`, and the
//! desktop Remote host binds it to the desktop's configured providers, so a phone sees the same
//! catalog and the same workspace records whichever process serves it.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_approvals::approval_mode::{ApprovalMode, legacy_workspace_tier, parse_approval_mode};
use aiden_config::PortableConfigStores;
use aiden_json::{Object, Value};
use aiden_provider_prefs::types::Provider;
use aiden_providers::remote_models::{REMOTE_MODEL_CATALOG_TOO_LARGE, RemoteModelService, RemoteModelSettings};
use aiden_remote_host::ports::{ModelsPort, WorkspacesPort};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use base64::Engine as _;
use sha2::Digest as _;

/// `GET /models` over the host's configured providers and its `settings.json`.
pub struct RemoteModels {
    /// The configured providers, re-read on every request so an edit shows up.
    list_providers: Arc<dyn Fn() -> Vec<Provider> + Send + Sync>,
    /// The settings document (`hiddenModelsByProvider`, the thinking maps, the last selection).
    get_settings: Arc<dyn Fn() -> Value + Send + Sync>,
}

impl RemoteModels {
    /// A projection over `list_providers` and `get_settings`.
    pub fn new(
        list_providers: Arc<dyn Fn() -> Vec<Provider> + Send + Sync>,
        get_settings: Arc<dyn Fn() -> Value + Send + Sync>,
    ) -> Self {
        Self { list_providers, get_settings }
    }
}

fn bounded(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

fn remote_model_settings(settings: &Value) -> RemoteModelSettings {
    RemoteModelSettings {
        hidden_models_by_provider: settings.get("hiddenModelsByProvider").cloned(),
        provider_thinking_by_model: settings.get("providerThinkingByModel").cloned(),
        google_thinking_by_model: settings.get("googleThinkingByModel").cloned(),
        codex_thinking_by_model: settings.get("codexThinkingByModel").cloned(),
        anthropic_thinking_by_model: settings.get("anthropicThinkingByModel").cloned(),
        last_provider_id: settings.get("lastProviderId").and_then(Value::as_str).map(str::to_owned),
        last_model: settings.get("lastModel").and_then(Value::as_str).map(str::to_owned),
        gemini_usage_scope: settings.get("geminiUsageScope").and_then(Value::as_str).map(str::to_owned),
    }
}

impl ModelsPort for RemoteModels {
    fn list(&self) -> HostResult<Value> {
        let providers = Arc::clone(&self.list_providers);
        let settings = Arc::clone(&self.get_settings);
        let service = RemoteModelService::new(
            Box::new(move || Ok((providers)())),
            Box::new(move || Ok(remote_model_settings(&(settings)()))),
        );
        let projection = service.list().map_err(|message| {
            if message == REMOTE_MODEL_CATALOG_TOO_LARGE {
                HostError::service(ErrorCode::InternalError, message, 503)
            } else {
                HostError::msg(message)
            }
        })?;
        Ok(projection.to_value())
    }
}

/// `workspaceRevision(workspace)`.
pub fn workspace_revision(workspace: &Object) -> String {
    let mut visible = Object::new();
    visible.insert("id", workspace.get("id").cloned().unwrap_or(Value::Null));
    visible.insert("name", workspace.get("name").cloned().unwrap_or(Value::Null));
    if let Some(permission) = workspace.get("permission") {
        visible.insert("permission", permission.clone());
    }
    visible.insert("memoryEnabled", (workspace.get("memoryEnabled") != Some(&Value::Bool(false))).into());
    visible.insert("hasFolder", has_folder(workspace).into());
    visible.insert(
        "managedBranch",
        workspace.get("managedWorktree").and_then(|m| m.get("branch")).cloned().unwrap_or(Value::Null),
    );
    visible.insert("createdAt", workspace.get("createdAt").cloned().unwrap_or(Value::Null));
    visible.insert("updatedAt", workspace.get("updatedAt").cloned().unwrap_or(Value::Null));
    let digest = sha2::Sha256::digest(aiden_json::to_string(&Value::Object(visible)).as_bytes());
    format!("rev_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest))
}

fn has_folder(workspace: &Object) -> bool {
    workspace.get("folderPath").and_then(Value::as_str).is_some_and(|p| !p.is_empty())
}

fn display_name_from_path(value: &str) -> Option<String> {
    value.split(['/', '\\']).rfind(|c| !c.is_empty()).map(|c| bounded(c, 120))
}

fn iso(value: Option<&Value>) -> String {
    value.and_then(Value::as_f64).and_then(|ms| aiden_remote_proto::time::iso_millis(ms as i64)).unwrap_or_default()
}

/// `projectAidenRemoteWorkspace(workspace, globalMode)` (no Git summary: the TS cache is cold on
/// a first read too).
pub fn project_workspace(workspace: &Object, global: ApprovalMode) -> Value {
    let mut out = Object::new();
    out.insert("id", workspace.get("id").cloned().unwrap_or(Value::Null));
    out.insert("name", workspace.get("name").cloned().unwrap_or(Value::Null));
    out.insert("permission", legacy_workspace_tier(&Value::Object(workspace.clone()), global).into());
    out.insert("memoryEnabled", (workspace.get("memoryEnabled") != Some(&Value::Bool(false))).into());
    out.insert("hasFolder", has_folder(workspace).into());
    let managed = workspace.get("managedWorktree").and_then(Value::as_object);
    out.insert("isManagedWorktree", managed.is_some().into());
    if workspace.get("noWorkspace") == Some(&Value::Bool(true)) {
        out.insert("noWorkspace", true.into());
    }
    if let Some(branch) = managed.and_then(|m| m.get("branch")).and_then(Value::as_str).filter(|b| !b.is_empty()) {
        out.insert("branchName", bounded(branch, 255).into());
    }
    if let Some(name) =
        managed.and_then(|m| m.get("repositoryPath")).and_then(Value::as_str).and_then(display_name_from_path)
    {
        out.insert("repositoryName", name.into());
    }
    out.insert("createdAt", iso(workspace.get("createdAt")).into());
    out.insert("updatedAt", iso(workspace.get("updatedAt")).into());
    out.insert("revision", workspace_revision(workspace).into());
    Value::Object(out)
}

/// `GET /workspaces` over `<userData>/config.json`.
pub struct Workspaces {
    /// Stores.
    pub stores: Arc<PortableConfigStores>,
}

impl Workspaces {
    fn raw(&self) -> Vec<Object> {
        self.stores
            .list_workspaces()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|w| w.as_object().cloned())
            .filter(|w| w.get("id").and_then(Value::as_str).is_some())
            .collect()
    }

    fn global(&self) -> ApprovalMode {
        let settings = self.stores.settings.load().unwrap_or(Value::Null);
        // The desktop keeps `settings.json`'s settings object under `settings`; `aiden serve`
        // reads a flat document. Both hosts answer the same `approvalMode`.
        let inner = settings.get("settings").unwrap_or(&settings);
        parse_approval_mode(inner.get("approvalMode")).unwrap_or(ApprovalMode::Ask)
    }

    /// The folder of workspace `id`, for the tools (never projected).
    pub fn folder(&self, id: &str) -> Option<PathBuf> {
        self.raw()
            .into_iter()
            .find(|w| w.get("id").and_then(Value::as_str) == Some(id))
            .and_then(|w| w.get("folderPath").and_then(Value::as_str).map(PathBuf::from))
    }

    /// Whether workspace `id` is a "No workspace" private chat folder.
    pub fn is_no_workspace(&self, id: &str) -> bool {
        self.raw().into_iter().any(|w| {
            w.get("id").and_then(Value::as_str) == Some(id) && w.get("noWorkspace") == Some(&Value::Bool(true))
        })
    }
}

/// `memoryEnabledForChat` reads the settings document and the chat's workspace.
impl aiden_memory::MemoryPolicyReader for Workspaces {
    fn settings(&self) -> Value {
        self.stores.settings.load().unwrap_or(Value::Null)
    }

    fn workspace(&self, id: &str) -> Option<Value> {
        self.raw().into_iter().find(|w| w.get("id").and_then(Value::as_str) == Some(id)).map(Value::Object)
    }
}

impl WorkspacesPort for Workspaces {
    fn list(&self) -> HostResult<Vec<Value>> {
        let global = self.global();
        Ok(self.raw().iter().map(|w| project_workspace(w, global)).collect())
    }

    fn get(&self, workspace_id: &str) -> HostResult<Option<Value>> {
        let global = self.global();
        Ok(self
            .raw()
            .iter()
            .find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id))
            .map(|w| project_workspace(w, global)))
    }
}
