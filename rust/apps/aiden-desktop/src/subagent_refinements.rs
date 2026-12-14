//! Settings → Subagents → Memory & refinements: the desktop side of
//! `subagent-memory-refinements-main.ts` (`subagents:refinements:get|suggest|apply|rollback|clear`).
//!
//! Overlays live in the profile (`<userData>/subagent-refinements/…`) through
//! [`aiden_subagents::refinements::SubagentRefinementStore`]. A suggestion is only ever asked for
//! by the person ("Suggest refinement from recent runs…"): it reads closed metadata of the agent's
//! recent terminal runs from the private run store, then makes one tool-free, uncached call on the
//! first connected non-ACP model (`resolveProposalRuntime`), bounded by 30 seconds.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_feature_settings::subagents as ui;
use aiden_json::Value;
use aiden_pi_ai::{AssistantMessage, Context, SimpleStreamOptions};
use aiden_subagents::eligibility::is_acp_harness_provider;
use aiden_subagents::feature_flag::{subagent_refinements_enabled, subagent_response_model_verify_enabled};
use aiden_subagents::refinements::{
    MAX_REFINEMENT_EVIDENCE_RUNS, REFINEMENT_PROPOSAL_TIMEOUT_MS, RefinementEvidenceRunSummary,
    RefinementProposalRuntime, SubagentRefinementStore, SuggestRefinementInput,
    collect_refinement_evidence_from_snapshots, subagent_refinement_view, suggest_subagent_refinement,
};
use aiden_subagents::wire::{SubagentRunSnapshot, SubagentRunSnapshotV2};

use crate::app::App;

/// `MAX_CHATS_SCANNED_FOR_EVIDENCE`.
const MAX_CHATS_SCANNED_FOR_EVIDENCE: usize = 40;
/// `REFINEMENT_SPENDING_OWNER = { kind: "chat", id: "settings:subagent-refinement" }`.
const REFINEMENT_SPENDING_OWNER: &str = "settings:subagent-refinement";

fn env_map(app: &App) -> HashMap<String, String> {
    app.env.env_snapshot.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

fn enabled(app: &App) -> bool {
    subagent_refinements_enabled(&env_map(app))
}

/// The profile store (`createSubagentRefinementStore({ profileRoot: userData })`).
pub fn store(app: &App) -> SubagentRefinementStore {
    let env = env_map(app);
    let clock = Arc::clone(&app.env.clock);
    let ids = Arc::clone(&app.env.ids);
    SubagentRefinementStore::new(
        app.paths.user_data.clone(),
        Arc::new(move || subagent_refinements_enabled(&env)),
        Arc::new(move || clock.now_ms()),
        Arc::new(move || ids.uuid().chars().filter(char::is_ascii_hexdigit).take(8).collect::<String>().to_lowercase()),
    )
}

/// `resolveScopeKey(scope)`: `(scopeKey, workspaceId)`.
fn resolve_scope(app: &App, scope: &str) -> Result<(String, Option<String>), String> {
    let Some(workspace_id) = scope.strip_prefix("workspace:") else {
        return Ok(("user".to_owned(), None));
    };
    let folder = app
        .workspaces
        .iter()
        .find(|w| w.id == workspace_id)
        .and_then(|w| w.folder_path.clone())
        .ok_or_else(|| "Workspace could not be resolved for subagent profile storage.".to_owned())?;
    let key = aiden_subagents::custom_agents::subagent_scope_key_for_workspace(Some(std::path::Path::new(&folder)))?;
    Ok((key, Some(workspace_id.to_owned())))
}

/// `listRecentTerminalRuns`: V2 runs of the 40 most recently updated ordinary chats (no Bot,
/// owned or ephemeral chats) in the workspace.
fn recent_runs(app: &App, workspace_id: Option<&str>) -> Vec<SubagentRunSnapshotV2> {
    let Ok(mut chats) = app.services.chats.list(workspace_id) else { return Vec::new() };
    chats.retain(|chat| {
        chat.get("botId").is_none_or(Value::is_null)
            && chat.get("owner").is_none_or(Value::is_null)
            && chat.get("ephemeral").and_then(Value::as_bool) != Some(true)
    });
    chats.sort_by(|a, b| {
        let at = |c: &aiden_json::Object| c.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0);
        at(b).total_cmp(&at(a))
    });
    chats.truncate(MAX_CHATS_SCANNED_FOR_EVIDENCE);
    let mut out = Vec::new();
    for chat in chats {
        let Some(id) = chat.get("id").and_then(Value::as_str) else { continue };
        for run in app.services.subagents_core.runs_for_chat(id) {
            if let SubagentRunSnapshot::V2(v2) = run {
                out.push(*v2);
            }
        }
    }
    out
}

fn evidence(app: &App, agent_name: &str, workspace_id: Option<&str>) -> Vec<RefinementEvidenceRunSummary> {
    collect_refinement_evidence_from_snapshots(
        &recent_runs(app, workspace_id),
        agent_name,
        workspace_id,
        MAX_REFINEMENT_EVIDENCE_RUNS,
    )
}

fn to_ui_view(view: aiden_subagents::refinements::SubagentRefinementView) -> ui::SubagentRefinementView {
    ui::SubagentRefinementView {
        enabled: view.enabled,
        agent_name: view.agent_name,
        scope_key: view.scope_key,
        readable: view.readable,
        unreadable_reason: view.unreadable_reason,
        active_text: view.active_text,
        active_revision_id: view.active_revision_id,
        revisions: view
            .revisions
            .into_iter()
            .map(|r| ui::SubagentRefinementRevision {
                revision_id: r.revision_id,
                created_at: r.created_at,
                summary: r.summary,
                char_count: r.char_count,
            })
            .collect(),
        recent_run_count: view.recent_run_count,
        max_chars: view.max_chars,
    }
}

/// `subagents:refinements:get` (`getRefinement`).
pub fn view(app: &App, agent_name: &str, scope: &str) -> ui::SubagentRefinementView {
    let fallback = |reason: String| ui::SubagentRefinementView {
        enabled: enabled(app),
        agent_name: agent_name.to_owned(),
        scope_key: scope.to_owned(),
        readable: false,
        unreadable_reason: Some(reason),
        ..ui::SubagentRefinementView::default()
    };
    if !aiden_subagents::custom_agents::is_valid_custom_agent_name(agent_name) {
        return fallback("Invalid subagent name.".to_owned());
    }
    let (scope_key, workspace_id) = match resolve_scope(app, scope) {
        Ok(resolved) => resolved,
        Err(err) => return fallback(err),
    };
    match store(app).load(&scope_key, agent_name) {
        Ok(loaded) => {
            let count = evidence(app, agent_name, workspace_id.as_deref()).len();
            to_ui_view(subagent_refinement_view(&loaded, enabled(app), count))
        }
        Err(err) => fallback(err),
    }
}

/// The resolved proposal model (`ResolvedModelRuntime`).
struct ProposalRuntime(aiden_chat_orchestration::title::TitleModelRuntime);

impl RefinementProposalRuntime for ProposalRuntime {
    fn provider_id(&self) -> String {
        self.0.provider_id.clone()
    }

    fn model_id(&self) -> String {
        self.0.model.id.clone()
    }

    /// `streamSimple(model, context, oneOffCallOptions({ maxTokens, maxRetryDelayMs: 0 }))`
    /// raced against the timeout; the stream is aborted when the timeout wins.
    fn call(
        &self,
        context: Context,
        call: &aiden_subagents::refinements::RefinementProposalCallOptions,
        timeout_ms: u64,
    ) -> Result<AssistantMessage, String> {
        let options = SimpleStreamOptions {
            api_key: self.0.api_key.clone(),
            temperature: None,
            sampling_params: None,
            max_tokens: Some(f64::from(call.max_tokens)),
            cache_retention: Some(call.cache_retention),
            session_id: None,
            headers: self.0.headers.clone(),
            metadata: None,
            tool_choice: None,
            reasoning: None,
            thinking_budgets: None,
            user_agent: None,
        };
        let stream = self.0.streams.stream_simple(&self.0.model, &context, &options)?;
        let abort = stream.abort_handle();
        aiden_subagents::refinements::race_refinement_proposal(
            timeout_ms,
            move || abort.abort(),
            move || stream.result().ok_or_else(|| "Refinement model did not return an assistant response.".to_owned()),
        )
    }
}

/// `resolveProposalRuntime`: the Subagents default model, then the Agent Slider's stops, then each
/// connected provider's default model; the first that resolves and is not an agent harness.
fn proposal_runtime(app: &App) -> Option<ProposalRuntime> {
    let pi = app.services.pi_runtime.as_ref()?;
    let settings = app.services.settings.get_raw().unwrap_or_default();
    let mut candidates: Vec<(String, String)> = Vec::new();
    if let Some(default) = settings
        .get("subagentModels")
        .and_then(Value::as_object)
        .and_then(|m| m.get("defaultModel"))
        .and_then(Value::as_str)
        && let Some(slash) = default.find('/').filter(|i| *i > 0)
    {
        candidates.push((default[..slash].to_owned(), default[slash + 1..].to_owned()));
    }
    for stop in app.agent_slider.iter().flat_map(|s| s.stops.iter()) {
        if let (Some(provider), Some(model)) = (&stop.provider_id, &stop.model) {
            candidates.push((provider.clone(), model.clone()));
        }
    }
    for provider in &app.providers.list {
        if !provider.has_key || is_acp_harness_provider(&provider.id) {
            continue;
        }
        if let Some(model) =
            provider.default_model.clone().filter(|m| !m.is_empty()).or_else(|| provider.models.first().cloned())
        {
            candidates.push((provider.id.clone(), model));
        }
    }
    candidates.into_iter().find_map(|(provider_id, model_id)| {
        if provider_id.is_empty() || model_id.is_empty() || is_acp_harness_provider(&provider_id) {
            return None;
        }
        let resolved = pi.title_runtime(&provider_id, &model_id).ok()?;
        (!is_acp_harness_provider(&resolved.provider_id)).then_some(ProposalRuntime(resolved))
    })
}

/// `subagents:refinements:suggest` (`suggestRefinement`).
pub fn suggest(app: &mut App, agent_name: &str, scope: &str) -> Result<ui::SubagentRefinementProposal, String> {
    let env = env_map(app);
    if !subagent_refinements_enabled(&env) {
        return Err("Subagent refinements are disabled.".to_owned());
    }
    if !aiden_subagents::custom_agents::is_valid_custom_agent_name(agent_name) {
        return Err("Invalid subagent name.".to_owned());
    }
    let (scope_key, workspace_id) = resolve_scope(app, scope)?;
    let evidence = evidence(app, agent_name, workspace_id.as_deref());
    let owner = aiden_generation_core::contracts::UsageOwner::Chat(REFINEMENT_SPENDING_OWNER.to_owned());
    let spending_refusal =
        app.services.limits.check_spending_refusal(&owner).map(|view| crate::turns::spending_refusal(&view));
    let settings = app.services.settings.get_raw().unwrap_or_default();
    let models = settings.get("subagentModels").and_then(Value::as_object);
    let verify_response_model = subagent_response_model_verify_enabled(&env)
        && models.and_then(|m| m.get("verifyResponseModel")).and_then(Value::as_bool) != Some(false);
    let aliases: Option<HashMap<String, Vec<String>>> =
        models.and_then(|m| m.get("modelResponseAliases")).and_then(Value::as_object).map(|map| {
            map.iter()
                .map(|(k, v)| {
                    let list = v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
                    (k.clone(), list.unwrap_or_default())
                })
                .collect()
        });
    let store = store(app);
    // Only resolved once the cheaper refusals have passed, as in TS.
    let runtime = if evidence.is_empty() || spending_refusal.is_some() { None } else { proposal_runtime(app) };
    let app_ref: &App = app;
    let spender = runtime.as_ref().map(|r| move |message: &AssistantMessage| record_spending(app_ref, &r.0, message));
    let usage_recorder =
        runtime.as_ref().map(|r| move |message: &AssistantMessage| record_usage(app_ref, &r.0, message));
    let proposal = suggest_subagent_refinement(
        SuggestRefinementInput {
            enabled: true,
            agent_name,
            scope_key: &scope_key,
            evidence,
            store: &store,
            spending_refusal,
            verify_response_model,
            aliases: aliases.as_ref(),
            timeout_ms: REFINEMENT_PROPOSAL_TIMEOUT_MS,
            now_ms: app_ref.now() as f64,
            record_spending: spender.as_ref().map(|f| f as &dyn Fn(&AssistantMessage)),
            record_usage: usage_recorder.as_ref().map(|f| f as &dyn Fn(&AssistantMessage)),
        },
        runtime.as_ref().map(|r| r as &dyn RefinementProposalRuntime),
        app_ref.services.pi_runtime.is_some(),
    )?;
    Ok(ui::SubagentRefinementProposal {
        agent_name: proposal.agent_name,
        scope_key: proposal.scope_key,
        current_text: proposal.current_text,
        proposed_text: proposal.proposed_text,
        rationale: proposal.rationale,
        run_count: proposal.run_count,
        model_label: proposal.model_label,
    })
}

/// `recordSpending` for the proposal reply (a local model's reply costs nothing).
fn record_spending(
    app: &App,
    runtime: &aiden_chat_orchestration::title::TitleModelRuntime,
    message: &AssistantMessage,
) {
    let cost = aiden_limits::spending_service::response_cost_usd(Some(message.usage.cost.total));
    if cost > 0.0 && aiden_limits::spending_service::spend_counts(runtime.local, || Ok(None)) {
        drop(
            app.services
                .limits
                .spending
                .record(&aiden_limits::spending_core::SpendingOwner::chat(REFINEMENT_SPENDING_OWNER), cost),
        );
    }
}

/// `recordUsage` (`source: "subagent"`) for the proposal reply.
fn record_usage(app: &App, runtime: &aiden_chat_orchestration::title::TitleModelRuntime, message: &AssistantMessage) {
    let usage = aiden_chat_orchestration::usage::ResponseUsage::from_assistant(
        message,
        &runtime.model,
        runtime.local,
        "subagent",
        app.now() as f64,
    );
    app.services.limits.usage_recorder(app.services.providers.clone()).record(&usage);
}

/// `subagents:refinements:apply`.
pub fn apply(app: &mut App, agent_name: &str, scope: &str, text: &str, summary: &str) -> Result<(), String> {
    let (scope_key, _) = resolve_scope(app, scope)?;
    store(app).apply(&scope_key, agent_name, text, Some(summary)).map(drop)
}

/// `subagents:refinements:rollback`.
pub fn rollback(app: &mut App, agent_name: &str, scope: &str, revision_id: &str) -> Result<(), String> {
    let (scope_key, _) = resolve_scope(app, scope)?;
    store(app).rollback(&scope_key, agent_name, revision_id).map(drop)
}

/// `subagents:refinements:clear`.
pub fn clear(app: &mut App, agent_name: &str, scope: &str) -> Result<(), String> {
    let (scope_key, _) = resolve_scope(app, scope)?;
    store(app).clear(&scope_key, agent_name).map(drop)
}
