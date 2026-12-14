//! Port of `main/services/subagents/subagent-model-runtime.ts`: binds the pure model-selection
//! policy ([`crate::model_selection`]) to host-resolved model runtimes. Each child's runtime is
//! resolved on the host from the chosen provider and model; nothing here touches permissions,
//! approvals, or workspace roots.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Object;
use aiden_provider_prefs::thinking::{ThinkingModel, normalize_provider_thinking_level};
use aiden_providers::generation_runtime::{
    ANTHROPIC_PROVIDER_ID, GOOGLE_PROVIDER_ID, OPENAI_CODEX_PROVIDER_ID, resolve_generation_thinking_level,
};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use crate::eligibility::can_dispatch_subagent_model;
use crate::model_selection::{
    GENERATION_THINKING_LEVELS, MAX_SUBAGENT_MODEL_CANDIDATES, MODEL_SCOPE_SLIDER_TOKEN, SubagentModelCandidate,
    SubagentModelPolicy, SubagentModelRequest, SubagentModelRuntimeFacts, SubagentModelSelection,
    SubagentModelSettings, finalize_subagent_model_with_policy, is_subagent_model_key, resolve_subagent_model_plan,
};

/// `SubagentModelRuntimeLike`: the provider deployment and the connection-bound model.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentModelRuntime {
    /// `provider.id`.
    pub provider_id: String,
    /// `provider.deployment` (`ProviderDeploymentFields`).
    pub deployment: Option<String>,
    /// `provider.baseUrl` (`ProviderDeploymentFields`).
    pub base_url: Option<String>,
    /// `model.id`.
    pub model_id: String,
    /// `model.reasoning`.
    pub reasoning: bool,
    /// `model.thinkingLevelMap`.
    pub thinking_level_map: Option<Object>,
    /// `model.cost` (dollars per million tokens), when the model declares one.
    pub cost: Option<SubagentModelCost>,
    /// `model.contextWindow`, when known.
    pub context_window: Option<u64>,
}

/// `model.cost` input/output prices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SubagentModelCost {
    pub input: f64,
    pub output: f64,
}

impl SubagentModelRuntime {
    /// `isLocalProviderDeployment(runtime.provider)`.
    pub fn local(&self) -> bool {
        aiden_provider_prefs::helpers::is_local_provider_deployment(
            self.deployment.as_deref(),
            self.base_url.as_deref(),
        )
    }

    fn thinking_model(&self) -> ThinkingModel {
        ThinkingModel { reasoning: Some(self.reasoning), thinking_level_map: self.thinking_level_map.clone() }
    }
}

/// `savedThinkingLevelFor`: the saved per-model effort from app settings (`googleThinkingByModel`,
/// `codexThinkingByModel`, `anthropicThinkingByModel`, or `providerThinkingByModel[provider]`).
pub fn saved_thinking_level_for(settings: &serde_json::Value, provider_id: &str, model_id: &str) -> Option<String> {
    let by_model = match provider_id {
        GOOGLE_PROVIDER_ID => settings.get("googleThinkingByModel"),
        OPENAI_CODEX_PROVIDER_ID => settings.get("codexThinkingByModel"),
        ANTHROPIC_PROVIDER_ID => settings.get("anthropicThinkingByModel"),
        _ => settings.get("providerThinkingByModel").and_then(|m| m.get(provider_id)),
    };
    by_model
        .and_then(|m| m.get(model_id))
        .and_then(serde_json::Value::as_str)
        .filter(|level| GENERATION_THINKING_LEVELS.contains(level))
        .map(str::to_owned)
}

/// `subagentModelRuntimeFacts`: efforts are exactly the levels Pi would send unchanged for this
/// model.
pub fn subagent_model_runtime_facts(
    runtime: &SubagentModelRuntime,
    saved_effort: Option<&str>,
) -> SubagentModelRuntimeFacts {
    let model = runtime.thinking_model();
    let supported: Vec<&str> = GENERATION_THINKING_LEVELS
        .iter()
        .copied()
        .filter(|level| resolve_generation_thinking_level(&runtime.provider_id, &model, Some(level)) == *level)
        .collect();
    let requested = saved_effort.unwrap_or_else(|| normalize_provider_thinking_level(&supported, None));
    let default_effort = resolve_generation_thinking_level(&runtime.provider_id, &model, Some(requested));
    SubagentModelRuntimeFacts {
        supported_efforts: supported.into_iter().map(str::to_owned).collect(),
        default_effort: default_effort.to_owned(),
        local: runtime.local(),
        cost_usd_per_m_output: runtime.cost.map(|c| c.output),
        cost_usd_per_m_input: runtime.cost.map(|c| c.input),
    }
}

/// `Provider.modelMetadata[model]` fields discovery reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentProviderModelMetadata {
    pub name: Option<String>,
    /// `llm` | `embedding` | `reranker` | `image` | `audio` | `video`.
    pub model_type: Option<String>,
}

/// `Pick<Provider, "id" | "label" | "needsKey" | "hasKey" | "models" | "defaultModel" | "modelMetadata">`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentConnectedProvider {
    pub id: String,
    pub label: String,
    pub needs_key: bool,
    pub has_key: bool,
    pub models: Vec<String>,
    pub default_model: Option<String>,
    pub model_metadata: BTreeMap<String, SubagentProviderModelMetadata>,
}

/// `subagentModelKey`.
fn model_key(candidate: &SubagentModelCandidate) -> String {
    format!("{}/{}", candidate.provider_id, candidate.model_id)
}

/// `eligibleProviderCandidate`.
fn eligible_provider_candidate(provider: &SubagentConnectedProvider, model_id: &str) -> Option<SubagentModelCandidate> {
    if !can_dispatch_subagent_model(&provider.id) {
        return None;
    }
    let metadata = provider.model_metadata.get(model_id);
    let label = provider.label.trim();
    let candidate = SubagentModelCandidate {
        provider_id: provider.id.clone(),
        provider_label: if label.is_empty() { provider.id.clone() } else { label.to_owned() },
        model_id: model_id.to_owned(),
        model_label: metadata
            .and_then(|m| m.name.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(model_id)
            .to_owned(),
    };
    if !is_subagent_model_key(&model_key(&candidate)) {
        return None;
    }
    if aiden_provider_prefs::helpers::is_non_chat_model(model_id, metadata.and_then(|m| m.model_type.as_deref()), None)
    {
        return None;
    }
    Some(candidate)
}

/// `preferredSubagentModelKeys`: configured defaults, role and custom-agent models, exact
/// `modelScope` keys (and the slider's models), then the allowlist, deduplicated in that order.
pub fn preferred_subagent_model_keys(
    settings: Option<&SubagentModelSettings>,
    slider_models: &[String],
) -> Vec<String> {
    let Some(settings) = settings else { return Vec::new() };
    let mut keys: Vec<String> = Vec::new();
    if let Some(default) = &settings.default_model {
        keys.push(default.clone());
    }
    for role in crate::wire::SubagentRole::ALL {
        if let Some(model) = settings.roles.get(&role).and_then(|r| r.model.as_ref()) {
            keys.push(model.clone());
        }
    }
    let mut custom: Vec<(&String, _)> = settings.custom_agents.iter().collect();
    custom.sort_by(|a, b| a.0.cmp(b.0));
    for (_, setting) in custom {
        if let Some(model) = &setting.model {
            keys.push(model.clone());
        }
    }
    if let Some(scope) = settings.model_scope.as_ref().filter(|s| s.mode == "selected") {
        for pattern in &scope.patterns {
            if pattern == MODEL_SCOPE_SLIDER_TOKEN {
                keys.extend(slider_models.iter().filter(|k| is_subagent_model_key(k)).cloned());
            } else if !pattern.contains('*') && is_subagent_model_key(pattern) {
                keys.push(pattern.clone());
            }
        }
    }
    // Role and default models come before the optional allowlist so a 128-entry allowlist cannot
    // crowd a connected configured choice out of discovery.
    if let Some(allowed) = &settings.allowed_models {
        keys.extend(allowed.iter().cloned());
    }
    let mut seen = HashSet::new();
    keys.retain(|k| seen.insert(k.clone()));
    keys
}

/// `subagentModelCandidatesFromProviders`: connected chat models, bounded without erasing later
/// providers. Preferred keys (allowlist / configured defaults) are kept when they are connected.
pub fn subagent_model_candidates_from_providers(
    providers: &[SubagentConnectedProvider],
    prefer: &[String],
) -> Vec<SubagentModelCandidate> {
    let mut by_key: HashMap<String, SubagentModelCandidate> = HashMap::new();
    let mut queues: Vec<std::collections::VecDeque<SubagentModelCandidate>> = Vec::new();
    for provider in providers {
        if provider.needs_key && !provider.has_key {
            continue;
        }
        let mut models: Vec<&String> = provider.models.iter().collect();
        // A stable sort that moves the default model first.
        models.sort_by_key(|m| Some(*m) != provider.default_model.as_ref());
        let mut queue = std::collections::VecDeque::new();
        for model_id in models {
            let Some(candidate) = eligible_provider_candidate(provider, model_id) else { continue };
            let key = model_key(&candidate);
            if by_key.contains_key(&key) {
                continue;
            }
            by_key.insert(key, candidate.clone());
            queue.push_back(candidate);
        }
        if !queue.is_empty() {
            queues.push(queue);
        }
    }
    let mut candidates: Vec<SubagentModelCandidate> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |candidate: Option<SubagentModelCandidate>, candidates: &mut Vec<SubagentModelCandidate>| {
        let Some(candidate) = candidate else { return };
        if candidates.len() >= MAX_SUBAGENT_MODEL_CANDIDATES {
            return;
        }
        if seen.insert(model_key(&candidate)) {
            candidates.push(candidate);
        }
    };
    for key in prefer {
        add(by_key.get(key).cloned(), &mut candidates);
    }
    while candidates.len() < MAX_SUBAGENT_MODEL_CANDIDATES && queues.iter().any(|q| !q.is_empty()) {
        for queue in &mut queues {
            add(queue.pop_front(), &mut candidates);
        }
    }
    candidates
}

/// `subagentModelCandidatesFromSettings(providers, settings, sliderModels)`.
pub fn subagent_model_candidates_from_connected(
    providers: &[SubagentConnectedProvider],
    settings: Option<&SubagentModelSettings>,
    slider_models: &[String],
) -> Vec<SubagentModelCandidate> {
    subagent_model_candidates_from_providers(providers, &preferred_subagent_model_keys(settings, slider_models))
}

/// `SubagentChildModel<Runtime>`: the finalized selection and the runtime it runs on.
#[derive(Debug, Clone)]
pub struct SubagentChildModel {
    pub selection: SubagentModelSelection,
    pub runtime: Arc<SubagentModelRuntime>,
}

/// Boxed future returned by [`ResolveSubagentModelRuntimeFn`].
pub type SubagentModelRuntimeFuture = Pin<Box<dyn Future<Output = Result<Arc<SubagentModelRuntime>, String>> + Send>>;
/// `resolveRuntime(providerId, modelId, signal)`.
pub type ResolveSubagentModelRuntimeFn =
    Arc<dyn Fn(String, String, CancellationToken) -> SubagentModelRuntimeFuture + Send + Sync>;
/// `savedEffort(providerId, modelId)`.
pub type SavedSubagentEffortFn = Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;

/// `SubagentModelResolverInput`.
pub struct SubagentModelResolverInput {
    pub policy: SubagentModelPolicy,
    pub parent_runtime: Arc<SubagentModelRuntime>,
    pub saved_effort: SavedSubagentEffortFn,
    pub resolve_runtime: ResolveSubagentModelRuntimeFn,
}

/// `createSubagentChildModelResolver`: resolve each child's model once per distinct choice. The
/// parent runtime is reused by identity so inherited children keep the exact parent binding.
/// Selection failures fail with the allowed values; there is no silent fallback.
pub struct SubagentChildModelResolver {
    policy: SubagentModelPolicy,
    parent_key: String,
    parent_facts: SubagentModelRuntimeFacts,
    saved_effort: SavedSubagentEffortFn,
    resolve_runtime: ResolveSubagentModelRuntimeFn,
    runtimes: Mutex<HashMap<String, Arc<OnceCell<Arc<SubagentModelRuntime>>>>>,
}

const AGENT_BACKED_PROVIDER_ERROR: &str = "Subagents are not available for agent-backed providers.";

impl SubagentChildModelResolver {
    pub fn new(input: SubagentModelResolverInput) -> Self {
        let parent_key = model_key(&input.policy.parent);
        let resolved_parent_facts = subagent_model_runtime_facts(
            &input.parent_runtime,
            (input.saved_effort)(&input.policy.parent.provider_id, &input.policy.parent.model_id).as_deref(),
        );
        // The parent's level was already resolved for this exact runtime, including custom
        // providers that keep "off" when no level was requested.
        let parent_facts = if resolved_parent_facts.supported_efforts.contains(&input.policy.parent_effort) {
            resolved_parent_facts
        } else {
            let mut efforts = vec![input.policy.parent_effort.clone()];
            efforts.extend(resolved_parent_facts.supported_efforts.iter().cloned());
            SubagentModelRuntimeFacts { supported_efforts: efforts, ..resolved_parent_facts }
        };
        let parent_cell = Arc::new(OnceCell::new_with(Some(Arc::clone(&input.parent_runtime))));
        let runtimes = Mutex::new(HashMap::from([(parent_key.clone(), parent_cell)]));
        Self {
            policy: input.policy,
            parent_key,
            parent_facts,
            saved_effort: input.saved_effort,
            resolve_runtime: input.resolve_runtime,
            runtimes,
        }
    }

    /// The policy this resolver selects under.
    pub fn policy(&self) -> &SubagentModelPolicy {
        &self.policy
    }

    /// Resolves one child's model (TS resolver without `inheritFrom`: the desktop never runs a
    /// depth-2 child, so every child plans against the parent).
    pub async fn resolve(
        &self,
        request: &SubagentModelRequest,
        signal: &CancellationToken,
    ) -> Result<SubagentChildModel, String> {
        let planned = resolve_subagent_model_plan(&self.policy, request)?;
        if !can_dispatch_subagent_model(&planned.candidate.provider_id) {
            return Err(AGENT_BACKED_PROVIDER_ERROR.to_owned());
        }
        let key = model_key(&planned.candidate);
        let cell =
            Arc::clone(self.runtimes.lock().unwrap_or_else(PoisonError::into_inner).entry(key.clone()).or_default());
        // A failed resolution leaves the cell empty, so the next child retries (TS deletes the
        // rejected promise from the cache).
        let runtime = cell
            .get_or_try_init(|| {
                (self.resolve_runtime)(
                    planned.candidate.provider_id.clone(),
                    planned.candidate.model_id.clone(),
                    signal.clone(),
                )
            })
            .await?
            .clone();
        if signal.is_cancelled() {
            return Err("This operation was aborted".to_owned());
        }
        if !can_dispatch_subagent_model(&runtime.provider_id) {
            return Err(AGENT_BACKED_PROVIDER_ERROR.to_owned());
        }
        let facts = if key == self.parent_key {
            self.parent_facts.clone()
        } else {
            subagent_model_runtime_facts(
                &runtime,
                (self.saved_effort)(&runtime.provider_id, &runtime.model_id).as_deref(),
            )
        };
        let selection = finalize_subagent_model_with_policy(&self.policy, &planned, &facts, Some(&self.parent_facts))?;
        Ok(SubagentChildModel { selection, runtime })
    }
}
