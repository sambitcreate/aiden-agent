//! Production-shaped Bot capability inventory ports:
//! `main/services/bot-capability-inventory-ports.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aiden_composio::service_tool::is_composio_service_server;
use aiden_mcp::exposure::mcp_server_offers_tools;
use aiden_mcp::server::McpServer;
use aiden_subagents::authority_v2::{SubagentMcpScopeV2, SubagentMcpToolScopeV2};
use serde_json::{Map, Value, json};

use crate::capability::abort::BotAbortSignal;
use crate::capability::catalog_main::{BotRetainedProvider, CapabilityInventoryPorts};
use crate::capability::connection_identity::COMPOSIO_SERVICE_ACCESS_IDENTITY;
use crate::capability::incarnation_store::BotCapabilityIncarnationStore;
use crate::capability::inventory_support::{
    AppSettings, BotApprovedLocationInput, BotResolvedSkill, ProviderConfig, digest_json, is_acp_harness_provider,
    is_model_hidden, is_non_chat_model,
};
use crate::capability::shared::{
    BOT_WEB_SEARCH_CAPABILITY_LABEL, BotNoticeStatus, CapResult, CapabilityError, bot_capability_facts_fingerprint,
};
use crate::capability::store_core::{BotCapabilityIncarnationInput, BotCapabilityIncarnationNamespace};

type LoadKeyFn = Arc<dyn Fn() -> CapResult<Vec<u8>> + Send + Sync>;
type LoadNoticeFn = Arc<dyn Fn(&str) -> CapResult<BotNoticeStatus> + Send + Sync>;
type ListProvidersFn = Arc<dyn Fn() -> CapResult<Vec<ProviderConfig>> + Send + Sync>;
type SignatureFn = Arc<dyn Fn(&ProviderConfig, &BotAbortSignal) -> CapResult<Option<String>> + Send + Sync>;
type ListServersFn = Arc<dyn Fn() -> CapResult<Vec<McpServer>> + Send + Sync>;
type ScopesFn = Arc<dyn Fn(&BotAbortSignal) -> CapResult<Vec<SubagentMcpScopeV2>> + Send + Sync>;
type ListSkillsFn = Arc<dyn Fn(Option<&str>) -> CapResult<Vec<BotResolvedSkill>> + Send + Sync>;
type LocationsFn = Arc<dyn Fn() -> CapResult<Vec<BotApprovedLocationInput>> + Send + Sync>;
type SettingsFn = Arc<dyn Fn() -> CapResult<AppSettings> + Send + Sync>;
type BoolFn = Arc<dyn Fn() -> bool + Send + Sync>;
type BoolResultFn = Arc<dyn Fn() -> CapResult<bool> + Send + Sync>;

/// All dependencies of `createBotCapabilityInventoryPorts`, as optional closures for easy wiring.
#[derive(Default, Clone)]
pub struct BotCapabilityInventoryPortDeps {
    /// Load the persisted opaque selection key.
    pub load_opaque_selection_key: Option<LoadKeyFn>,
    /// Load notice status for an audience.
    pub load_notice_status: Option<LoadNoticeFn>,
    /// List canonical providers.
    pub list_providers: Option<ListProvidersFn>,
    /// Provider credential signature.
    pub provider_credential_signature: Option<SignatureFn>,
    /// The signature the same grant may have been approved with before, when there is one.
    pub earlier_provider_signature: Option<SignatureFn>,
    /// List MCP servers.
    pub list_mcp_servers: Option<ListServersFn>,
    /// Inspect MCP scopes.
    pub inspect_mcp_scopes: Option<ScopesFn>,
    /// List resolved skills.
    pub list_skills: Option<ListSkillsFn>,
    /// List approved locations.
    pub list_approved_locations: Option<LocationsFn>,
    /// Incarnation store.
    pub incarnations: Option<Arc<dyn BotCapabilityIncarnationStore>>,
    /// Settings.
    pub get_settings: Option<SettingsFn>,
    /// Web Search readiness.
    pub web_search_availability: Option<BoolResultFn>,
    /// Subagents availability.
    pub subagents_available: Option<BoolFn>,
    /// Host Computer Use support.
    pub computer_use_supported: Option<BoolFn>,
    /// Browser agent access.
    pub browser_agent_access: Option<BoolResultFn>,
    /// Bot computers readiness.
    pub bot_computers_ready: Option<BoolResultFn>,
    /// Shell fingerprint override.
    pub shell_fingerprint: Option<String>,
    /// Full Mac fingerprint override.
    pub full_mac_scope_fingerprint: Option<String>,
    /// Bot home fingerprint override.
    pub bot_home_scope_fingerprint: Option<String>,
}

fn unconfigured(label: &str) -> CapabilityError {
    CapabilityError::Message(format!("{label} is not configured"))
}

impl BotCapabilityInventoryPortDeps {
    fn call_key(&self) -> CapResult<Vec<u8>> {
        (self.load_opaque_selection_key.as_ref().ok_or_else(|| unconfigured("loadOpaqueSelectionKey"))?)()
    }

    fn call_notice(&self, audience_id: &str) -> CapResult<BotNoticeStatus> {
        (self.load_notice_status.as_ref().ok_or_else(|| unconfigured("loadNoticeStatus"))?)(audience_id)
    }

    fn call_providers(&self) -> CapResult<Vec<ProviderConfig>> {
        (self.list_providers.as_ref().ok_or_else(|| unconfigured("listProviders"))?)()
    }

    fn call_signature(&self, provider: &ProviderConfig, signal: &BotAbortSignal) -> CapResult<Option<String>> {
        (self.provider_credential_signature.as_ref().ok_or_else(|| unconfigured("providerCredentialSignature"))?)(
            provider, signal,
        )
    }

    fn call_mcp_servers(&self) -> CapResult<Vec<McpServer>> {
        (self.list_mcp_servers.as_ref().ok_or_else(|| unconfigured("listMcpServers"))?)()
    }

    fn call_mcp_scopes(&self, signal: &BotAbortSignal) -> CapResult<Vec<SubagentMcpScopeV2>> {
        (self.inspect_mcp_scopes.as_ref().ok_or_else(|| unconfigured("inspectMcpScopes"))?)(signal)
    }

    fn call_skills(&self, target: Option<&str>) -> CapResult<Vec<BotResolvedSkill>> {
        (self.list_skills.as_ref().ok_or_else(|| unconfigured("listSkills"))?)(target)
    }

    fn call_locations(&self) -> CapResult<Vec<BotApprovedLocationInput>> {
        (self.list_approved_locations.as_ref().ok_or_else(|| unconfigured("listApprovedLocations"))?)()
    }

    fn call_incarnations(&self) -> CapResult<Arc<dyn BotCapabilityIncarnationStore>> {
        self.incarnations.clone().ok_or_else(|| unconfigured("incarnations"))
    }

    fn call_settings(&self) -> CapResult<AppSettings> {
        (self.get_settings.as_ref().ok_or_else(|| unconfigured("getSettings"))?)()
    }

    fn call_web_search(&self) -> CapResult<bool> {
        (self.web_search_availability.as_ref().ok_or_else(|| unconfigured("webSearchAvailability"))?)()
    }

    fn call_subagents(&self) -> bool {
        self.subagents_available.as_ref().is_some_and(|f| f())
    }
}

fn platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "other"
    }
}

fn facts(value: Value) -> String {
    bot_capability_facts_fingerprint(&value)
}

fn connection_inventory(servers: &[McpServer], scopes: &[SubagentMcpScopeV2]) -> Vec<Value> {
    let scope_by_server: HashMap<&str, &SubagentMcpScopeV2> =
        scopes.iter().map(|scope| (scope.server_id.as_str(), scope)).collect();
    servers
        .iter()
        .map(|server| {
            let offered = server.enabled && mcp_server_offers_tools(Some(server.exposure));
            let scope = if offered { scope_by_server.get(server.id.as_str()).copied() } else { None };
            let description = if !server.enabled {
                "Turned off in Aiden"
            } else if !offered {
                "Turned off for the model in Aiden"
            } else if scope.is_some() {
                "Connected MCP tools"
            } else {
                "Unavailable until Aiden can verify this connection"
            };
            let available = offered && scope.is_some_and(|scope| !scope.tools.is_empty());
            let tools: Vec<Value> = scope
                .map(|scope| {
                    scope
                        .tools
                        .iter()
                        .map(|tool| {
                            let (effect, effect_fingerprint) = match tool {
                                SubagentMcpToolScopeV2::Read { .. } => {
                                    ("read", digest_json(&json!({ "effect": "read" })))
                                }
                                SubagentMcpToolScopeV2::Mutating { effect_profile, .. } => {
                                    ("mutating", effect_profile.fingerprint.clone())
                                }
                            };
                            json!({
                                "name": tool.tool_name(),
                                "inputSchemaFingerprint": tool.schema_hash(),
                                "outputSchemaFingerprint": digest_json(&json!({ "outputSchema": "not_declared" })),
                                "effect": effect,
                                "effectFingerprint": effect_fingerprint,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let connection_fingerprint = match scope {
                Some(scope) => scope.connection_fingerprint.clone(),
                None => {
                    // `McpServer` keeps an absent list or map as an empty one.
                    let list = (!server.args.is_empty()).then(|| json!(server.args));
                    let env = (!server.env.is_empty()).then(|| json!(server.env));
                    let headers = (!server.headers.is_empty()).then(|| json!(server.headers));
                    let mut fallback = Map::new();
                    fallback.insert("id".to_owned(), json!(server.id));
                    fallback.insert("transport".to_owned(), json!(server.transport.as_str()));
                    fallback.insert("command".to_owned(), json!(server.command));
                    fallback.insert("args".to_owned(), json!(list));
                    fallback.insert("env".to_owned(), json!(env));
                    fallback.insert("url".to_owned(), json!(server.url));
                    fallback.insert("headers".to_owned(), json!(headers));
                    fallback.insert("oauth".to_owned(), json!(server.oauth));
                    fallback.insert("presetId".to_owned(), json!(server.preset_id));
                    fallback.insert("enabled".to_owned(), Value::Bool(server.enabled));
                    if !mcp_server_offers_tools(Some(server.exposure)) {
                        fallback.insert("hiddenFromModel".to_owned(), Value::Bool(true));
                    }
                    fallback.insert("unavailable".to_owned(), Value::Bool(true));
                    facts(Value::Object(fallback))
                }
            };
            let mut map = Map::new();
            map.insert("sourceId".to_owned(), Value::String(server.id.clone()));
            if is_composio_service_server(server) {
                map.insert("accessIdentity".to_owned(), Value::String(COMPOSIO_SERVICE_ACCESS_IDENTITY.to_owned()));
            }
            map.insert("label".to_owned(), Value::String(server.name.clone()));
            map.insert("description".to_owned(), Value::String(description.to_owned()));
            map.insert("available".to_owned(), Value::Bool(available));
            map.insert("connectionFingerprint".to_owned(), Value::String(connection_fingerprint));
            map.insert("tools".to_owned(), Value::Array(tools));
            Value::Object(map)
        })
        .collect()
}

fn provider_inventory(
    provider: &ProviderConfig,
    incarnation: &crate::capability::store_core::BotCapabilityIncarnation,
) -> Option<Value> {
    if provider.id.is_empty() || provider.label.is_empty() || provider.models.is_empty() {
        return None;
    }
    let available = provider.needs_key != Some(true) || provider.has_key == Some(true);
    let mut connection = Map::new();
    connection.insert("id".to_owned(), Value::String(provider.id.clone()));
    connection.insert("kind".to_owned(), Value::String(provider.kind.clone()));
    connection.insert("baseUrl".to_owned(), Value::String(provider.base_url.clone()));
    connection.insert("needsKey".to_owned(), provider.needs_key.map(Value::Bool).unwrap_or(Value::Null));
    connection.insert("hasKey".to_owned(), provider.has_key.map(Value::Bool).unwrap_or(Value::Null));
    connection.insert("deployment".to_owned(), provider.deployment.clone().map(Value::String).unwrap_or(Value::Null));
    connection.insert("isBuiltin".to_owned(), Value::Bool(provider.is_builtin == Some(true)));
    connection.insert("resourceIncarnation".to_owned(), Value::String(incarnation.resource_incarnation.clone()));
    connection.insert("credentialIncarnation".to_owned(), Value::String(incarnation.credential_incarnation.clone()));
    let connection_fingerprint = facts(Value::Object(connection));
    let mut models = Vec::new();
    for model_id in &provider.models {
        let metadata = provider.model_metadata.get(model_id);
        let metadata_type = metadata.and_then(|m| m.metadata_type.as_deref());
        if model_id.is_empty() || is_non_chat_model(model_id, metadata_type) {
            continue;
        }
        let vision_override = metadata.and_then(|m| m.overrides.as_ref()).and_then(|o| o.vision);
        let base_vision = metadata.and_then(|m| m.vision);
        let supports_images = vision_override.or(base_vision) == Some(true)
            && metadata.and_then(|m| m.overrides.as_ref()).and_then(|o| o.max_images) != Some(0);
        let model_fingerprint = facts(json!({
            "providerId": provider.id,
            "modelId": model_id,
            "supportsImages": supports_images,
        }));
        models.push(json!({
            "sourceId": model_id,
            "label": metadata.and_then(|m| m.name.clone()).unwrap_or_else(|| model_id.clone()),
            "available": available,
            "supportsImages": supports_images,
            "modelFingerprint": model_fingerprint,
        }));
    }
    if models.is_empty() {
        return None;
    }
    Some(json!({
        "sourceId": provider.id,
        "label": provider.label,
        "available": available,
        "connectionFingerprint": connection_fingerprint,
        "models": models,
    }))
}

fn bot_catalog_provider_inputs(
    providers: &[ProviderConfig],
    hidden: Option<&Value>,
    retained: &[BotRetainedProvider],
) -> Vec<ProviderConfig> {
    let provider_by_id: HashMap<&str, &ProviderConfig> =
        providers.iter().map(|provider| (provider.id.as_str(), provider)).collect();
    let mut retained_models: Vec<(String, Vec<String>)> = Vec::new();
    for pair in retained {
        let Some(provider) = provider_by_id.get(pair.source_provider_id.as_str()) else {
            continue;
        };
        if !provider.models.contains(&pair.source_model_id) {
            continue;
        }
        match retained_models.iter_mut().find(|(id, _)| id == &pair.source_provider_id) {
            Some((_, models)) => {
                if !models.contains(&pair.source_model_id) {
                    models.push(pair.source_model_id.clone());
                }
            }
            None => retained_models.push((pair.source_provider_id.clone(), vec![pair.source_model_id.clone()])),
        }
    }
    let mut ordered: Vec<&ProviderConfig> = Vec::new();
    let mut ordered_ids: HashSet<&str> = HashSet::new();
    for (id, _) in &retained_models {
        if let Some(provider) = provider_by_id.get(id.as_str())
            && ordered_ids.insert(provider.id.as_str())
        {
            ordered.push(provider);
        }
    }
    for provider in providers {
        if ordered_ids.insert(provider.id.as_str()) {
            ordered.push(provider);
        }
    }
    let mut selected: Vec<ProviderConfig> = Vec::new();
    let mut remaining_models = crate::capability::shared::limits::MODELS_TOTAL;
    for provider in ordered {
        if selected.len() >= crate::capability::shared::limits::PROVIDERS || remaining_models == 0 {
            break;
        }
        if provider.needs_key == Some(true) && provider.has_key != Some(true) {
            continue;
        }
        if is_acp_harness_provider(&provider.id) {
            continue;
        }
        let retained_for_provider = retained_models
            .iter()
            .find(|(id, _)| id == &provider.id)
            .map(|(_, models)| models.clone())
            .unwrap_or_default();
        let mut seen: HashSet<String> = HashSet::new();
        let mut models: Vec<String> = Vec::new();
        let mut ordered_models: Vec<String> = retained_for_provider.clone();
        ordered_models.extend(provider.models.iter().cloned());
        for model_id in ordered_models {
            if models.len() >= crate::capability::shared::limits::MODELS_PER_PROVIDER
                || models.len() >= remaining_models
            {
                break;
            }
            if model_id.is_empty() || seen.contains(&model_id) {
                continue;
            }
            let hidden_model = is_model_hidden(hidden, &provider.id, &model_id);
            if hidden_model && !retained_for_provider.contains(&model_id) {
                continue;
            }
            let metadata_type = provider.model_metadata.get(&model_id).and_then(|m| m.metadata_type.as_deref());
            if is_non_chat_model(&model_id, metadata_type) {
                continue;
            }
            seen.insert(model_id.clone());
            models.push(model_id);
        }
        if models.is_empty() {
            continue;
        }
        remaining_models -= models.len();
        let mut filtered = provider.clone();
        filtered.models = models;
        selected.push(filtered);
    }
    selected
}

fn ordinary_inventory(
    settings: &AppSettings,
    web_search_ready: bool,
    subagents_available: bool,
    computer_use_supported: bool,
    browser_agent_access: bool,
    bot_computers_ready: bool,
) -> Vec<Value> {
    let values: Vec<(&str, &str, &str, bool)> = vec![
        (
            "web",
            BOT_WEB_SEARCH_CAPABILITY_LABEL,
            "Search the web through Aiden's configured service.",
            web_search_ready,
        ),
        (
            "browser",
            "Browser",
            "Browse the web in its own browser, with its own sign-ins, which you can watch in its Browser view.",
            browser_agent_access,
        ),
        (
            "computer_use",
            "Computer Use",
            "Use the Mac visually through Aiden's existing attended controls.",
            computer_use_supported && settings.computer_use_enabled == Some(true),
        ),
        (
            "computer",
            "Bot computer",
            "Use a computer, a Linux virtual machine apart from your Mac (shared with other Bots or its own) that you can watch and take over. Give it one in its profile.",
            bot_computers_ready,
        ),
        (
            "schedules",
            "Schedules",
            "Suggest Bot routines that post into this chat after you approve them.",
            settings.scheduled_tasks_enabled != Some(false),
        ),
        ("subagents", "Subagents", "Delegate bounded parts of a task to Aiden subagents.", subagents_available),
        ("tasks", "Task tracking", "Keep a saved checklist and show progress for multi-step work.", true),
    ];
    values
        .into_iter()
        .map(|(kind, label, description, available)| {
            let capability_fingerprint = facts(json!({
                "kind": kind,
                "available": available,
                "contract": "aiden-bot-capability-v1",
            }));
            json!({
                "kind": kind,
                "label": label,
                "description": description,
                "available": available,
                "capabilityFingerprint": capability_fingerprint,
            })
        })
        .collect()
}

/// The adapter returned by `createBotCapabilityInventoryPorts`.
pub struct BotCapabilityInventoryPortsAdapter {
    deps: BotCapabilityInventoryPortDeps,
}

impl BotCapabilityInventoryPortsAdapter {
    /// Load the persisted opaque selection key.
    pub fn load_opaque_selection_key(&self) -> CapResult<Vec<u8>> {
        self.deps.call_key()
    }

    /// Load notice status for an audience.
    pub fn load_notice_status(&self, audience_id: &str) -> CapResult<BotNoticeStatus> {
        self.deps.call_notice(audience_id)
    }

    /// List providers.
    pub fn list_providers(&self, signal: &BotAbortSignal, retained: &[BotRetainedProvider]) -> CapResult<Value> {
        signal.check()?;
        let all_providers = self.deps.call_providers()?;
        let settings = self.deps.call_settings()?;
        let configured_providers: Vec<&ProviderConfig> = all_providers
            .iter()
            .filter(|provider| provider.needs_key != Some(true) || provider.has_key == Some(true))
            .collect();
        let mut signatures: Vec<(String, String)> = Vec::new();
        for provider in &configured_providers {
            if let Some(signature) = self.deps.call_signature(provider, signal)? {
                signatures.push((provider.id.clone(), signature));
            }
        }
        let signature_by_provider: HashMap<String, String> = signatures.into_iter().collect();
        let signed_configured: Vec<ProviderConfig> = configured_providers
            .iter()
            .filter(|provider| signature_by_provider.contains_key(&provider.id))
            .map(|provider| (*provider).clone())
            .collect();
        let configured =
            bot_catalog_provider_inputs(&signed_configured, settings.hidden_models_by_provider.as_ref(), retained);
        let resources: Vec<BotCapabilityIncarnationInput> = configured
            .iter()
            .map(|provider| BotCapabilityIncarnationInput {
                source_id: provider.id.clone(),
                credential_signature: signature_by_provider.get(&provider.id).cloned().unwrap_or_default(),
            })
            .collect();
        let store = self.deps.call_incarnations()?;
        if let Some(earlier) = &self.deps.earlier_provider_signature {
            for provider in &signed_configured {
                let signature = &signature_by_provider[&provider.id];
                if let Some(other) = earlier(provider, signal)?.filter(|other| other != signature) {
                    store.adopt_provider_signature(&provider.id, &other, signature)?;
                }
            }
        }
        let incarnations = store.reconcile_namespace(BotCapabilityIncarnationNamespace::Provider, &resources, None)?;
        let by_id: HashMap<String, &crate::capability::store_core::BotCapabilityIncarnation> =
            incarnations.iter().map(|value| (value.source_id.clone(), value)).collect();
        let mut providers = Vec::new();
        for provider in &configured {
            let Some(incarnation) = by_id.get(&provider.id) else { continue };
            if let Some(projected) = provider_inventory(provider, incarnation) {
                providers.push(projected);
            }
        }
        signal.check()?;
        Ok(Value::Array(providers))
    }

    /// Inspect Mac file scopes.
    pub fn inspect_mac_files(&self, signal: &BotAbortSignal) -> CapResult<Value> {
        signal.check()?;
        let full_mac_fingerprint =
            self.deps.full_mac_scope_fingerprint.clone().unwrap_or_else(|| {
                digest_json(&json!({ "contract": "aiden-full-mac-v1", "platform": platform_name() }))
            });
        let bot_home_fingerprint = self
            .deps
            .bot_home_scope_fingerprint
            .clone()
            .unwrap_or_else(|| digest_json(&json!({ "contract": "aiden-bot-home-v1" })));
        let locations = self.deps.call_locations()?;
        let approved: Vec<Value> = locations
            .into_iter()
            .map(|location| {
                let mut map = Map::new();
                map.insert("sourceId".to_owned(), Value::String(location.source_id));
                map.insert("label".to_owned(), Value::String(location.label));
                if let Some(description) = location.description {
                    map.insert("description".to_owned(), Value::String(description));
                }
                map.insert("available".to_owned(), Value::Bool(location.available));
                map.insert("scopeFingerprint".to_owned(), Value::String(location.scope_fingerprint));
                Value::Object(map)
            })
            .collect();
        Ok(json!({
            "fullMac": { "available": true, "scopeFingerprint": full_mac_fingerprint },
            "botHome": { "available": true, "scopeFingerprint": bot_home_fingerprint },
            "approvedLocations": approved,
        }))
    }

    /// Inspect shell.
    pub fn inspect_shell(&self, signal: &BotAbortSignal) -> CapResult<Value> {
        signal.check()?;
        let shell_fingerprint = self.deps.shell_fingerprint.clone().unwrap_or_else(|| {
            digest_json(&json!({ "contract": "aiden-coding-tools-shell-v1", "platform": platform_name() }))
        });
        Ok(json!({ "available": true, "shellFingerprint": shell_fingerprint }))
    }

    /// Inspect connections.
    pub fn inspect_connections(&self, signal: &BotAbortSignal) -> CapResult<Value> {
        let servers = self.deps.call_mcp_servers()?;
        let scopes = self.deps.call_mcp_scopes(signal)?;
        signal.check()?;
        Ok(Value::Array(connection_inventory(&servers, &scopes)))
    }

    /// Whether skills are enabled globally.
    pub fn skills_enabled(&self) -> CapResult<bool> {
        Ok(self.deps.call_settings()?.skills_enabled != Some(false))
    }

    /// Inspect skills.
    pub fn inspect_skills(&self, signal: &BotAbortSignal, target_bot_id: Option<&str>) -> CapResult<Value> {
        signal.check()?;
        if self.deps.call_settings()?.skills_enabled == Some(false) {
            return Ok(Value::Array(Vec::new()));
        }
        let resolved = self.deps.call_skills(target_bot_id)?;
        if self.deps.call_settings()?.skills_enabled == Some(false) {
            return Ok(Value::Array(Vec::new()));
        }
        signal.check()?;
        let mut partitions: Vec<String> = vec!["global".to_owned()];
        if let Some(bot_id) = target_bot_id {
            let partition = format!("bot:{bot_id}");
            if !partitions.contains(&partition) {
                partitions.push(partition);
            }
        }
        for skill in &resolved {
            let partition = skill.incarnation_partition.clone().unwrap_or_else(|| "global".to_owned());
            if !partitions.contains(&partition) {
                partitions.push(partition);
            }
        }
        let incarnation_store = self.deps.call_incarnations()?;
        let credential_signature = digest_json(&json!({ "contract": "aiden-skill-no-credential-v1" }));
        let mut incarnations = Vec::new();
        for partition in &partitions {
            let resources: Vec<BotCapabilityIncarnationInput> = resolved
                .iter()
                .filter(|skill| skill.incarnation_partition.as_deref().unwrap_or("global") == partition.as_str())
                .map(|skill| BotCapabilityIncarnationInput {
                    source_id: skill.source_id.clone(),
                    credential_signature: credential_signature.clone(),
                })
                .collect();
            incarnations.extend(incarnation_store.reconcile_namespace(
                BotCapabilityIncarnationNamespace::Skill,
                &resources,
                Some(partition.as_str()),
            )?);
        }
        let by_id: HashMap<String, &crate::capability::store_core::BotCapabilityIncarnation> =
            incarnations.iter().map(|value| (value.source_id.clone(), value)).collect();
        let skills: Vec<Value> = resolved
            .iter()
            .map(|skill| {
                let resource_incarnation =
                    by_id.get(&skill.source_id).map(|value| value.resource_incarnation.clone()).unwrap_or_default();
                let identity_fingerprint = facts(json!({
                    "sourceId": skill.source_id,
                    "label": skill.label,
                    "resourceIncarnation": resource_incarnation,
                }));
                let content_fingerprint = facts(json!({
                    "sourceId": skill.source_id,
                    "label": skill.label,
                    "description": skill.description,
                    "instructions": skill.instructions,
                    "resourceIncarnation": resource_incarnation,
                }));
                json!({
                    "sourceId": skill.source_id,
                    "label": skill.label,
                    "description": skill.description,
                    "available": skill.available,
                    "identityFingerprint": identity_fingerprint,
                    "contentFingerprint": content_fingerprint,
                })
            })
            .collect();
        signal.check()?;
        Ok(Value::Array(skills))
    }

    /// Inspect ordinary capabilities.
    pub fn inspect_other_capabilities(&self, signal: &BotAbortSignal) -> CapResult<Value> {
        let settings = self.deps.call_settings()?;
        let web_search_ready = self.deps.call_web_search()?;
        let browser_agent_access = match &self.deps.browser_agent_access {
            Some(f) => f()?,
            None => false,
        };
        let bot_computers_ready = match &self.deps.bot_computers_ready {
            Some(f) => f().unwrap_or(false),
            None => false,
        };
        signal.check()?;
        Ok(Value::Array(ordinary_inventory(
            &settings,
            web_search_ready,
            self.deps.call_subagents(),
            self.deps.computer_use_supported.as_ref().is_some_and(|f| f()),
            browser_agent_access,
            bot_computers_ready,
        )))
    }
}

impl CapabilityInventoryPorts for BotCapabilityInventoryPortsAdapter {
    fn load_opaque_selection_key(&self) -> CapResult<Vec<u8>> {
        self.deps.call_key()
    }

    fn load_notice_status(&self, audience_id: &str) -> CapResult<BotNoticeStatus> {
        self.deps.call_notice(audience_id)
    }

    fn list_providers(&self, signal: &BotAbortSignal, retained: &[BotRetainedProvider]) -> CapResult<Value> {
        self.list_providers(signal, retained)
    }

    fn inspect_mac_files(&self, signal: &BotAbortSignal) -> CapResult<Value> {
        self.inspect_mac_files(signal)
    }

    fn inspect_shell(&self, signal: &BotAbortSignal) -> CapResult<Value> {
        self.inspect_shell(signal)
    }

    fn inspect_connections(&self, signal: &BotAbortSignal) -> CapResult<Value> {
        self.inspect_connections(signal)
    }

    fn skills_enabled(&self) -> CapResult<bool> {
        self.skills_enabled()
    }

    fn inspect_skills(&self, signal: &BotAbortSignal, target_bot_id: Option<&str>) -> CapResult<Value> {
        self.inspect_skills(signal, target_bot_id)
    }

    fn inspect_other_capabilities(&self, signal: &BotAbortSignal) -> CapResult<Value> {
        self.inspect_other_capabilities(signal)
    }
}

/// `createBotCapabilityInventoryPorts`.
pub fn create_bot_capability_inventory_ports(
    dependencies: BotCapabilityInventoryPortDeps,
) -> BotCapabilityInventoryPortsAdapter {
    BotCapabilityInventoryPortsAdapter { deps: dependencies }
}
