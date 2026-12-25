//! TS `llm-client.ts` `subagentModelPolicy` + `createSubagentChildModelResolver` binding for the
//! desktop: Settings → Subagents → Models (`subagentModels`), the Agent Slider's stops, and every
//! connected provider decide which models a turn's `subagent` tool offers and which model each
//! child actually runs on. Bot turns keep their children on the parent model.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_config::PortableConfigStores;
use aiden_provider_prefs::thinking::ThinkingModel;
use aiden_providers::generation_runtime::resolve_generation_thinking_level;
use aiden_subagents::contracts::SubagentTaskRequest;
use aiden_subagents::model_runtime::{
    SubagentChildModelResolver, SubagentConnectedProvider, SubagentModelCost, SubagentModelResolverInput,
    SubagentModelRuntime, SubagentProviderModelMetadata, saved_thinking_level_for,
    subagent_model_candidates_from_connected,
};
use aiden_subagents::model_selection::{
    SubagentModelCandidate, SubagentModelPolicy, SubagentModelRequest, parse_subagent_model_settings,
};
use aiden_subagents::supervisor::BoxFuture;
use aiden_subagents::supervisor::{ResolvedSupervisorChildModel, SupervisorModelSelector};
use tokio_util::sync::CancellationToken;

use crate::turns::generation::PiRuntime;

/// One turn's model policy and the resolver its children select through.
pub struct DesktopSubagentModelBinding {
    pub policy: SubagentModelPolicy,
    pub resolver: Arc<SubagentChildModelResolver>,
}

/// Per-chat state: the current turn's requested thinking level and its model binding.
#[derive(Default)]
pub struct DesktopSubagentModelPolicies {
    thinking: Mutex<HashMap<String, Option<String>>>,
    bindings: Mutex<HashMap<String, Arc<DesktopSubagentModelBinding>>>,
}

impl DesktopSubagentModelPolicies {
    /// The turn's requested thinking level (`effectiveThinkingLevel`), resolved against the parent
    /// runtime when the policy is built.
    pub fn register_turn_thinking(&self, chat_id: &str, thinking_level: Option<String>) {
        self.thinking.lock().unwrap_or_else(PoisonError::into_inner).insert(chat_id.to_owned(), thinking_level);
    }

    fn thinking(&self, chat_id: &str) -> Option<String> {
        self.thinking.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned().flatten()
    }

    /// Stores (or clears) the chat's current binding.
    pub fn set(&self, chat_id: &str, binding: Option<Arc<DesktopSubagentModelBinding>>) {
        let mut bindings = self.bindings.lock().unwrap_or_else(PoisonError::into_inner);
        match binding {
            Some(binding) => bindings.insert(chat_id.to_owned(), binding),
            None => bindings.remove(chat_id),
        };
    }

    /// Lets go of every chat's binding (`crate::quit`): each reaches the model runtime, and through
    /// it the services that own these policies.
    pub fn clear(&self) {
        let bindings = std::mem::take(&mut *self.bindings.lock().unwrap_or_else(PoisonError::into_inner));
        drop(bindings);
    }

    /// The chat's current binding, if its turn built one.
    pub fn get(&self, chat_id: &str) -> Option<Arc<DesktopSubagentModelBinding>> {
        self.bindings.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned()
    }

    /// Builds the turn's binding (TS `subagentModelPolicy`). `None` when the parent model does
    /// not resolve, so children keep the parent model and overrides are refused.
    pub fn bind(
        &self,
        pi: &PiRuntime,
        stores: &PortableConfigStores,
        chat_id: &str,
        provider_id: &str,
        model_id: &str,
        overrides_allowed: bool,
    ) -> Option<Arc<DesktopSubagentModelBinding>> {
        let (provider, model) = pi.model_runtime_identity(provider_id, model_id).ok()?;
        let parent_runtime = Arc::new(runtime_of(&provider, &model));
        let parent_effort = resolve_generation_thinking_level(
            &provider.id,
            &ThinkingModel { reasoning: Some(model.reasoning), thinking_level_map: model.thinking_level_map.clone() },
            self.thinking(chat_id).as_deref(),
        )
        .to_owned();
        let settings: serde_json::Value = stores
            .settings
            .load()
            .ok()
            .and_then(|doc| doc.get("settings").cloned())
            .and_then(|inner| serde_json::to_value(&inner).ok())
            .unwrap_or(serde_json::Value::Null);
        // Bot and Assistant runtimes are bound by their grant, so their children always run on the
        // parent model. Model choice never reaches capabilities.
        let model_settings = if overrides_allowed {
            settings.get("subagentModels").and_then(parse_subagent_model_settings)
        } else {
            None
        };
        let slider_models: Vec<String> = crate::hosts::models::load_agent_slider_state(stores)
            .0
            .map(|slider| {
                slider
                    .stops
                    .iter()
                    .filter_map(|stop| match (stop.provider_id.as_deref(), stop.model.as_deref()) {
                        (Some(p), Some(m)) if !p.trim().is_empty() && !m.trim().is_empty() => Some(format!("{p}/{m}")),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let candidates = if overrides_allowed {
            let providers: Vec<SubagentConnectedProvider> = pi.providers().iter().map(connected_provider).collect();
            subagent_model_candidates_from_connected(&providers, model_settings.as_ref(), &slider_models)
        } else {
            Vec::new()
        };
        let model_label = if model.name.trim().is_empty() { model.id.clone() } else { model.name.trim().to_owned() };
        let policy = SubagentModelPolicy {
            parent: SubagentModelCandidate {
                provider_id: provider.id.clone(),
                provider_label: provider.label.clone(),
                model_id: model.id.clone(),
                model_label,
            },
            parent_effort,
            candidates,
            overrides_allowed,
            settings: model_settings,
            slider_models,
        };
        let saved_settings = settings;
        let resolve_pi = pi.clone();
        let resolver = Arc::new(SubagentChildModelResolver::new(SubagentModelResolverInput {
            policy: policy.clone(),
            parent_runtime,
            saved_effort: Arc::new(move |p, m| saved_thinking_level_for(&saved_settings, p, m)),
            resolve_runtime: Arc::new(move |provider_id: String, model_id: String, _signal| {
                let pi = resolve_pi.clone();
                Box::pin(async move {
                    let (provider, model) = pi.model_runtime_identity(&provider_id, &model_id)?;
                    Ok(Arc::new(runtime_of(&provider, &model)))
                })
            }),
        }));
        let binding = Arc::new(DesktopSubagentModelBinding { policy, resolver });
        self.set(chat_id, Some(Arc::clone(&binding)));
        Some(binding)
    }
}

/// The model a background helper of the chat's turn runs on (`launchResolvedTasks`,
/// `subagent-background-bridge.ts:566-586`): what the turn's policy picks for the task. `None`
/// without a policy, which leaves the turn's own model and refuses a task that asks for another.
pub(crate) async fn background_child_model(
    policies: &DesktopSubagentModelPolicies,
    chat_id: &str,
    task: &SubagentTaskRequest,
) -> Result<Option<ResolvedSupervisorChildModel>, String> {
    let Some(binding) = policies.get(chat_id) else {
        if task.model.is_some() || task.effort.is_some() {
            return Err("Subagent model and effort overrides are not available for this response; omit them to use the current model.".to_owned());
        }
        return Ok(None);
    };
    let selector =
        DesktopSubagentModelSelector { resolver: Arc::clone(&binding.resolver), signal: CancellationToken::new() };
    let chosen = selector.select(task.clone()).await?;
    if aiden_subagents::eligibility::is_acp_harness_provider(&chosen.provider_id) {
        return Err("ACP harness providers cannot run background subagents.".to_owned());
    }
    Ok(Some(chosen))
}

/// `SubagentModelRuntimeLike` from a resolved provider and model.
fn runtime_of(provider: &aiden_provider_prefs::types::Provider, model: &aiden_pi_ai::Model) -> SubagentModelRuntime {
    SubagentModelRuntime {
        provider_id: provider.id.clone(),
        deployment: provider.deployment.clone(),
        base_url: Some(provider.base_url.clone()),
        model_id: model.id.clone(),
        reasoning: model.reasoning,
        thinking_level_map: model.thinking_level_map.clone(),
        cost: Some(SubagentModelCost { input: model.cost.input, output: model.cost.output }),
        context_window: (model.context_window.is_finite() && model.context_window > 0.0)
            .then_some(model.context_window as u64),
    }
}

fn connected_provider(provider: &aiden_provider_prefs::types::Provider) -> SubagentConnectedProvider {
    SubagentConnectedProvider {
        id: provider.id.clone(),
        label: provider.label.clone(),
        needs_key: provider.needs_key,
        has_key: provider.has_key,
        models: provider.models.clone(),
        default_model: provider.default_model.clone(),
        model_metadata: provider
            .model_metadata
            .iter()
            .flatten()
            .map(|(id, meta)| {
                (
                    id.clone(),
                    SubagentProviderModelMetadata { name: meta.name.clone(), model_type: meta.model_type.clone() },
                )
            })
            .collect(),
    }
}

/// The supervisor's child model selector over a turn's resolver (TS `resolveChildModel`).
pub struct DesktopSubagentModelSelector {
    pub resolver: Arc<SubagentChildModelResolver>,
    pub signal: CancellationToken,
}

impl SupervisorModelSelector for DesktopSubagentModelSelector {
    fn select<'a>(&'a self, task: SubagentTaskRequest) -> BoxFuture<'a, Result<ResolvedSupervisorChildModel, String>> {
        Box::pin(async move {
            let request = SubagentModelRequest {
                role: task.role,
                custom_agent_name: task.agent.clone(),
                model: task.model.clone(),
                effort: task.effort.clone(),
            };
            let chosen = self.resolver.resolve(&request, &self.signal).await?;
            Ok(ResolvedSupervisorChildModel {
                provider_id: chosen.selection.provider_id,
                model_id: chosen.selection.model_id,
                thinking_level: chosen.selection.effort,
                selection_source: chosen.selection.model_source,
                context_window: chosen.runtime.context_window,
            })
        })
    }
}

/// TS `resolveLiveResponseModelVerification()` (background-subagent-main.ts) bound to one child
/// runtime: active when `subagentResponseModelVerifyEnabled()` and `settings.subagentModels
/// .verifyResponseModel !== false`, carrying `modelResponseAliases`.
pub(crate) fn live_response_model_verification(
    tools: &crate::subagent_tools::DesktopSubagentTools,
    provider_id: &str,
    model_id: &str,
) -> Option<aiden_subagents::child_runtime::SubagentResponseModelVerificationPolicy> {
    if !aiden_subagents::feature_flag::subagent_response_model_verify_enabled(tools.env_map()) {
        return None;
    }
    let settings: serde_json::Value = tools
        .config_stores()
        .settings
        .load()
        .ok()
        .and_then(|doc| doc.get("settings").cloned())
        .and_then(|inner| serde_json::to_value(&inner).ok())
        .unwrap_or(serde_json::Value::Null);
    let model_settings = settings.get("subagentModels").and_then(parse_subagent_model_settings);
    if model_settings.as_ref().and_then(|s| s.verify_response_model) == Some(false) {
        return None;
    }
    Some(aiden_subagents::child_runtime::SubagentResponseModelVerificationPolicy {
        expected_provider_id: provider_id.to_owned(),
        expected_model_id: model_id.to_owned(),
        aliases: model_settings.and_then(|s| s.model_response_aliases),
    })
}
