//! `GET /models` and `GET /workspaces` projections over a profile (`aiden-remote-models.ts`,
//! `projectAidenRemoteWorkspace`). No path, key or folder ever reaches a projection.
//!
//! Shared by both hosts: `aiden-server` binds [`RemoteModels`] to its `ProviderBook`, and the
//! desktop Remote host binds it to the desktop's configured providers, so a phone sees the same
//! catalog and the same workspace records whichever process serves it.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_approvals::approval_mode::{ApprovalMode, legacy_workspace_tier, parse_approval_mode};
use aiden_composer_core::agent_slider::{
    AgentSliderInventory, AgentSliderProvider, AgentSliderStop, AgentSliderStopUnavailableReason,
    resolve_agent_slider_stop,
};
use aiden_config::PortableConfigStores;
use aiden_json::{Object, Value};
use aiden_pi_ai::catalog::without_transport;
use aiden_provider_prefs::types::Provider;
use aiden_providers::remote_models::{
    MAX_REMOTE_MODEL_CATALOG_BYTES, REMOTE_MODEL_CATALOG_TOO_LARGE, RemoteModelService, RemoteModelSettings,
    ResolvedRemoteModel, fitted_thinking_level, is_acp_harness_provider,
};
use aiden_remote_host::ports::{ModelsPort, WorkspacesPort};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_shared::generation_thinking::is_generation_thinking_level;
use base64::Engine as _;
use sha2::Digest as _;

/// `GET /models` over the host's configured providers and its `settings.json`.
pub struct RemoteModels {
    /// The configured providers, re-read on every request so an edit shows up.
    list_providers: Arc<dyn Fn() -> Vec<Provider> + Send + Sync>,
    /// The settings document (`hiddenModelsByProvider`, the thinking maps, the last selection).
    get_settings: Arc<dyn Fn() -> Value + Send + Sync>,
    unsupported: UnsupportedReason,
}

/// Why this app can't send to a provider's model that is not listed; `None` when it is missing for
/// another reason.
pub type UnsupportedReason = Arc<dyn Fn(&str, Option<&str>) -> Option<String> + Send + Sync>;

impl RemoteModels {
    /// A projection over `list_providers` and `get_settings`.
    pub fn new(
        list_providers: Arc<dyn Fn() -> Vec<Provider> + Send + Sync>,
        get_settings: Arc<dyn Fn() -> Value + Send + Sync>,
    ) -> Self {
        Self { list_providers, get_settings, unsupported: Arc::new(|provider_id, _| without_transport(provider_id)) }
    }

    /// For a host where a person may give any provider's id an address of its own, so that the id
    /// does not decide.
    #[must_use]
    pub fn with_unsupported(mut self, unsupported: UnsupportedReason) -> Self {
        self.unsupported = unsupported;
        self
    }
}

fn bounded(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

/// `readableAgentSlider(settings)`: the slider the settings store loaded, unless it marked the
/// stored one unreadable (`agentSliderUnreadable`, set by the config store as in TS).
fn readable_agent_slider(settings: &Value) -> Option<&Value> {
    if settings.get("agentSliderUnreadable").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    settings.get("agentSlider").filter(|slider| slider.is_object())
}

/// One stored stop, read as the host stored it.
fn slider_stops(slider: &Value) -> Vec<AgentSliderStop> {
    let opt = |stop: &Value, key: &str| stop.get(key).and_then(Value::as_str).map(str::to_owned);
    slider
        .get("stops")
        .and_then(Value::as_array)
        .map(|stops| {
            stops
                .iter()
                .filter_map(|stop| {
                    Some(AgentSliderStop {
                        id: opt(stop, "id")?,
                        label: opt(stop, "label")?,
                        provider_id: opt(stop, "providerId"),
                        model: opt(stop, "model"),
                        thinking_level: opt(stop, "thinkingLevel"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `agentSliderBytesBound(slider)`: an upper bound on the projected slider's size.
fn agent_slider_bytes_bound(slider: Option<&Value>) -> usize {
    let Some(slider) = slider else { return 0 };
    let wide = "x".repeat(256 * 6);
    let stops: Vec<Value> = slider_stops(slider)
        .iter()
        .map(|stop| {
            let mut out = Object::new();
            out.insert("id", Value::from(stop.id.as_str()));
            out.insert("label", Value::from(stop.label.as_str()));
            out.insert("providerId", Value::from(stop.provider_id.as_deref().unwrap_or("")));
            out.insert("modelId", Value::from(stop.model.as_deref().unwrap_or("")));
            out.insert("providerLabel", Value::from(wide.as_str()));
            out.insert("modelLabel", Value::from(wide.as_str()));
            out.insert("thinkingLevel", Value::from("medium"));
            out.insert("availability", Value::from("provider-missing"));
            Value::Object(out)
        })
        .collect();
    let mut widest = Object::new();
    widest.insert("homeStopId", slider.get("homeStopId").cloned().unwrap_or(Value::from("")));
    widest.insert("stops", Value::Array(stops));
    aiden_json::to_string(&Value::Object(widest)).len() + 16
}

fn unavailable_reason(reason: AgentSliderStopUnavailableReason) -> &'static str {
    match reason {
        AgentSliderStopUnavailableReason::Unassigned => "unassigned",
        AgentSliderStopUnavailableReason::ProviderMissing => "provider-missing",
        AgentSliderStopUnavailableReason::NotSignedIn => "not-signed-in",
        AgentSliderStopUnavailableReason::ModelMissing => "model-missing",
        AgentSliderStopUnavailableReason::Hidden => "hidden",
    }
}

/// `projectAgentSlider`: each stop is checked as the desktop checks it; one that would run on
/// the computer but that this catalog leaves out is `computer-only`. Ids and the level go only
/// with `ready`. Nothing is substituted.
fn project_agent_slider(slider: &Value, configured: &[Provider], catalog: &Value, settings: &Value) -> Value {
    let hidden = settings.get("hiddenModelsByProvider").cloned();
    let usable: Vec<&Provider> = configured.iter().filter(|p| !is_acp_harness_provider(&p.id)).collect();
    let inventory = AgentSliderInventory {
        providers: usable
            .iter()
            .map(|p| AgentSliderProvider {
                id: p.id.clone(),
                models: p.models.clone(),
                needs_key: p.needs_key,
                has_key: p.has_key,
            })
            .collect(),
        hidden_models_by_provider: hidden,
    };
    let projected_providers = catalog.get("providers").and_then(Value::as_array).cloned().unwrap_or_default();
    let stops: Vec<Value> = slider_stops(slider)
        .iter()
        .map(|stop| {
            let mut out = Object::new();
            out.insert("id", Value::from(stop.id.as_str()));
            out.insert("label", Value::from(stop.label.as_str()));
            let finish = |mut out: Object, availability: &str| {
                out.insert("availability", Value::from(availability));
                Value::Object(out)
            };
            let (Some(provider_id), Some(model)) = (
                stop.provider_id.as_deref().filter(|p| !p.is_empty()),
                stop.model.as_deref().filter(|m| !m.is_empty()),
            ) else {
                return finish(out, "unassigned");
            };
            if is_acp_harness_provider(provider_id) {
                return finish(out, "computer-only");
            }
            let configured_provider = usable.iter().find(|p| p.id == provider_id);
            match resolve_agent_slider_stop(stop, &inventory) {
                Err(reason) => {
                    if let Some(provider) = configured_provider {
                        out.insert("providerLabel", Value::from(bounded(&provider.label, 256)));
                    }
                    let name = configured_provider.and_then(|p| p.metadata(model)).and_then(|m| m.name.as_deref());
                    if matches!(
                        reason,
                        AgentSliderStopUnavailableReason::NotSignedIn | AgentSliderStopUnavailableReason::Hidden
                    ) && let Some(name) = name.filter(|n| !n.is_empty())
                    {
                        out.insert("modelLabel", Value::from(bounded(name, 256)));
                    }
                    finish(out, unavailable_reason(reason))
                }
                Ok(_) => {
                    let projected_provider =
                        projected_providers.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(provider_id));
                    let projected = projected_provider.and_then(|p| {
                        p.get("models").and_then(Value::as_array).and_then(|models| {
                            models.iter().find(|m| m.get("id").and_then(Value::as_str) == Some(model))
                        })
                    });
                    let (Some(projected_provider), Some(projected)) = (projected_provider, projected) else {
                        return finish(out, "computer-only");
                    };
                    let levels: Vec<String> = projected
                        .get("thinkingLevels")
                        .and_then(Value::as_array)
                        .map(|l| {
                            l.iter()
                                .filter_map(Value::as_str)
                                .filter(|l| is_generation_thinking_level(l))
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let level = stop
                        .thinking_level
                        .as_deref()
                        .and_then(|requested| fitted_thinking_level(provider_id, &levels, Some(requested)));
                    out.insert("providerId", Value::from(provider_id));
                    out.insert("modelId", Value::from(model));
                    out.insert("providerLabel", projected_provider.get("label").cloned().unwrap_or(Value::from("")));
                    out.insert("modelLabel", projected.get("label").cloned().unwrap_or(Value::from("")));
                    if let Some(level) = level {
                        out.insert("thinkingLevel", Value::from(level.as_str()));
                    }
                    finish(out, "ready")
                }
            }
        })
        .collect();
    let mut out = Object::new();
    out.insert("stops", Value::Array(stops));
    out.insert("homeStopId", slider.get("homeStopId").cloned().unwrap_or(Value::from("")));
    Value::Object(out)
}

fn remote_model_settings(settings: &Value) -> RemoteModelSettings {
    let slider = readable_agent_slider(settings);
    RemoteModelSettings {
        last_thinking_level: settings.get("lastThinkingLevel").and_then(Value::as_str).map(str::to_owned),
        agent_slider: slider.is_some(),
        agent_slider_reserve_bytes: agent_slider_bytes_bound(slider),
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

fn too_large_or_message(message: String) -> HostError {
    if message == REMOTE_MODEL_CATALOG_TOO_LARGE {
        HostError::service(ErrorCode::InternalError, message, 503)
    } else {
        HostError::msg(message)
    }
}

impl RemoteModels {
    fn service(&self) -> RemoteModelService {
        let providers = Arc::clone(&self.list_providers);
        let settings = Arc::clone(&self.get_settings);
        RemoteModelService::new(
            Box::new(move || Ok((providers)())),
            Box::new(move || Ok(remote_model_settings(&(settings)()))),
        )
    }

    /// `hostHasAgentSlider`: a phone's chosen stop is saved only while the slider here is readable.
    pub fn has_agent_slider(&self) -> bool {
        readable_agent_slider(&(self.get_settings)()).is_some()
    }

    /// `resolve(providerId, modelId, { allowExistingPinnedGemini })`: the provider and model a
    /// remote turn may run on, with TS's `invalid_request` refusals.
    pub fn resolve(
        &self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
        allow_existing_pinned_gemini: bool,
    ) -> HostResult<ResolvedRemoteModel> {
        self.service().resolve_with(provider_id, model_id, allow_existing_pinned_gemini).map_err(|message| {
            let unsupported = provider_id.and_then(|id| self.unsupported(id, model_id));
            HostError::service(ErrorCode::InvalidRequest, unsupported.unwrap_or(message), 400)
        })
    }
}

impl ModelsPort for RemoteModels {
    fn refuse_selection(&self, provider_id: &str, allow_existing_pinned_gemini: bool) -> HostResult<()> {
        let refused = |message: String| Err(HostError::service(ErrorCode::InvalidRequest, message, 400));
        if is_acp_harness_provider(provider_id) {
            return refused(aiden_providers::remote_models::acp_harness_unavailable_reason(provider_id));
        }
        let settings = (self.get_settings)();
        if provider_id == "google"
            && !allow_existing_pinned_gemini
            && settings.get("geminiUsageScope").and_then(Value::as_str) == Some("transcription_only")
        {
            return refused("Google chat models are off while Gemini is configured for transcription only.".to_owned());
        }
        Ok(())
    }

    fn unsupported(&self, provider_id: &str, model_id: Option<&str>) -> Option<String> {
        (self.unsupported)(provider_id, model_id)
    }

    fn list(&self) -> HostResult<Value> {
        let projection = self.service().list().map_err(too_large_or_message)?;
        let mut value = projection.to_value();
        let settings = (self.get_settings)();
        if let Some(slider) = readable_agent_slider(&settings) {
            let configured = (self.list_providers)();
            let projected = project_agent_slider(slider, &configured, &value, &settings);
            if let Some(object) = value.as_object_mut() {
                object.insert("agentSlider", projected);
            }
            if aiden_json::to_string(&value).len() > MAX_REMOTE_MODEL_CATALOG_BYTES {
                return Err(too_large_or_message(REMOTE_MODEL_CATALOG_TOO_LARGE.to_owned()));
            }
        }
        Ok(value)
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

/// The global Memory switch over a profile's `settings.json` (`settings.load()` /
/// `settings.update({ memoryEnabled })`), as both the desktop host and `aiden-server` wire
/// `AidenRemoteMemorySettingsService`.
pub struct ConfigMemorySettings(pub Arc<PortableConfigStores>);

impl ConfigMemorySettings {
    fn settings(&self) -> HostResult<Value> {
        let document = self.0.settings.load().map_err(|error| HostError::msg(error.to_string()))?;
        Ok(document
            .get("settings")
            .filter(|settings| settings.is_object())
            .cloned()
            .unwrap_or(Value::Object(Object::new())))
    }

    /// `GET`/`PATCH /memory/settings` over this profile; `on_changed` runs after a saved write.
    pub fn service(
        stores: Arc<PortableConfigStores>,
        on_changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Arc<aiden_remote_host::memory_settings::MemorySettingsService> {
        Arc::new(aiden_remote_host::memory_settings::MemorySettingsService::new(Arc::new(Self(stores)), on_changed))
    }
}

impl aiden_remote_host::memory_settings::MemorySettingsStore for ConfigMemorySettings {
    fn get_settings(&self) -> aiden_remote_host::util::BoxFut<'_, HostResult<Value>> {
        Box::pin(async move { self.settings() })
    }

    fn set_memory_enabled(&self, enabled: bool) -> aiden_remote_host::util::BoxFut<'_, HostResult<Value>> {
        Box::pin(async move {
            let mut patch = Object::new();
            patch.insert("memoryEnabled", Value::Bool(enabled));
            self.0.patch_settings(patch).map_err(|error| HostError::msg(error.to_string()))?;
            self.settings()
        })
    }
}
