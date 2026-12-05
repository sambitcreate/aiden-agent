//! `GET /models` and `GET /workspaces` projections over the profile (`aiden-remote-models.ts`,
//! `projectAidenRemoteWorkspace`). No path, key or folder ever reaches a projection.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_approvals::approval_mode::{ApprovalMode, legacy_workspace_tier, parse_approval_mode};
use aiden_config::PortableConfigStores;
use aiden_json::{Object, Value};
use aiden_remote_host::HostResult;
use aiden_remote_host::ports::{ModelsPort, WorkspacesPort};
use base64::Engine as _;
use sha2::Digest as _;

use crate::runtime::ProviderBook;

const MAX_MODEL_ID: usize = 256;

/// `GET /models` over the configured keyless providers.
pub struct Models {
    /// Providers.
    pub providers: ProviderBook,
}

fn bounded(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

impl ModelsPort for Models {
    fn list(&self) -> HostResult<Value> {
        let settings = self.providers.settings();
        let mut providers: Vec<Value> = Vec::new();
        let configured = self.providers.all();
        for provider in configured.iter().filter(|p| !p.needs_key || p.has_key) {
            let mut models = Vec::new();
            for id in &provider.models {
                if id.is_empty() || id.chars().count() > MAX_MODEL_ID {
                    continue;
                }
                let metadata = provider.model_metadata.as_ref().and_then(|m| m.get(id));
                if metadata.and_then(|m| m.model_type.as_deref()) == Some("embedding") {
                    continue;
                }
                let mut model = Object::new();
                model.insert("id", id.as_str().into());
                model.insert("label", bounded(metadata.and_then(|m| m.name.as_deref()).unwrap_or(id), 256).into());
                model.insert("supportsImages", (metadata.and_then(|m| m.vision) == Some(true)).into());
                let levels: Vec<String> = metadata
                    .and_then(|m| m.thinking_levels.clone())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|l| ["off", "minimal", "low", "medium", "high", "xhigh", "max"].contains(&l.as_str()))
                    .take(8)
                    .collect();
                if let Some(first) = levels.first().cloned() {
                    let default = if levels.iter().any(|l| l == "medium") { "medium".to_owned() } else { first };
                    model.insert(
                        "thinkingLevels",
                        Value::Array(levels.iter().map(|l| Value::from(l.as_str())).collect()),
                    );
                    model.insert("defaultThinkingLevel", default.into());
                    model.insert(
                        "thinkingCanDisable",
                        (metadata.and_then(|m| m.thinking_can_disable) != Some(false)).into(),
                    );
                }
                models.push(Value::Object(model));
            }
            if models.is_empty() {
                continue;
            }
            let mut entry = Object::new();
            entry.insert("id", provider.id.as_str().into());
            entry.insert("label", bounded(&provider.label, 256).into());
            entry.insert("models", Value::Array(models));
            providers.push(Value::Object(entry));
        }
        let last_provider = settings.get("lastProviderId").and_then(Value::as_str);
        let last_model = settings.get("lastModel").and_then(Value::as_str);
        let selected = providers
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == last_provider)
            .or_else(|| providers.first());
        let mut defaults = Object::new();
        if let Some(provider) = selected {
            let provider_id = provider.get("id").and_then(Value::as_str).unwrap_or_default();
            let models = provider.get("models").and_then(Value::as_array).cloned().unwrap_or_default();
            let has = |id: &str| models.iter().any(|m| m.get("id").and_then(Value::as_str) == Some(id));
            let own_default = configured.iter().find(|p| p.id == provider_id).and_then(|p| p.default_model.clone());
            let model = last_model
                .filter(|m| has(m))
                .map(str::to_owned)
                .or_else(|| own_default.filter(|m| has(m)))
                .or_else(|| models.first().and_then(|m| m.get("id")).and_then(Value::as_str).map(str::to_owned));
            if let Some(model) = model {
                defaults.insert("providerId", provider_id.into());
                defaults.insert("modelId", model.into());
            }
        }
        let mut out = Object::new();
        out.insert("providers", Value::Array(providers));
        out.insert("defaults", Value::Object(defaults));
        Ok(Value::Object(out))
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
        parse_approval_mode(settings.get("approvalMode")).unwrap_or(ApprovalMode::Ask)
    }

    /// The folder of workspace `id`, for the tools (never projected).
    pub fn folder(&self, id: &str) -> Option<PathBuf> {
        self.raw()
            .into_iter()
            .find(|w| w.get("id").and_then(Value::as_str) == Some(id))
            .and_then(|w| w.get("folderPath").and_then(Value::as_str).map(PathBuf::from))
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
