//! Settings → Subagents → Memory & refinements: the desktop side of
//! `subagent-memory-refinements-main.ts` (`subagents:refinements:get|suggest|apply|rollback|clear`).
//!
//! Overlays live in the profile (`<userData>/subagent-refinements/…`) through
//! [`aiden_subagents::refinements::SubagentRefinementStore`]. A suggestion is only ever asked for
//! by the person ("Suggest refinement from recent runs…"): it reads closed metadata of the agent's
//! recent terminal runs from the private run store, then makes one tool-free, uncached call on the
//! first connected non-ACP model (`resolveProposalRuntime`), bounded by 30 seconds.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_chat_orchestration::title::TitleModelRuntime;
use aiden_feature_settings::subagents as ui;
use aiden_json::Value;
use aiden_kernel::Slot;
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
use crate::providers::book::ProviderBook;
use crate::turns::generation::PiRuntime;
use crate::turns::limits::Limits;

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

/// Where the recent runs are kept. Reading them opens a file per chat, so not on the window's thread.
struct RunHistory {
    chats: Arc<aiden_chats::ChatStore>,
    runs: Arc<crate::subagents_core::DesktopSubagentCore>,
}

impl RunHistory {
    fn of(app: &App) -> Self {
        Self { chats: Arc::clone(&app.services.chats), runs: Arc::clone(&app.services.subagents_core) }
    }

    /// `listRecentTerminalRuns`: V2 runs of the 40 most recently updated ordinary chats (no Bot,
    /// owned or ephemeral chats) in the workspace.
    fn recent_runs(&self, workspace_id: Option<&str>) -> Vec<SubagentRunSnapshotV2> {
        let Ok(mut chats) = self.chats.list(workspace_id) else { return Vec::new() };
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
            for run in self.runs.runs_for_chat(id) {
                if let SubagentRunSnapshot::V2(v2) = run {
                    out.push(*v2);
                }
            }
        }
        out
    }

    fn evidence(&self, agent_name: &str, workspace_id: Option<&str>) -> Vec<RefinementEvidenceRunSummary> {
        collect_refinement_evidence_from_snapshots(
            &self.recent_runs(workspace_id),
            agent_name,
            workspace_id,
            MAX_REFINEMENT_EVIDENCE_RUNS,
        )
    }
}

/// How long a count of recent runs stands.
const COUNT_STALE_MS: i64 = 5_000;

#[derive(Default)]
struct RunCount {
    count: usize,
    read_at: Option<i64>,
    reading: bool,
}

/// How many recent runs each agent has, by name and workspace.
type RunCounts = HashMap<(String, Option<String>), RunCount>;

static RUN_COUNTS: Slot<Mutex<RunCounts>> = Slot::new();

slot_feature!(
    /// The owner of the recent runs' counts.
    RefinementRunCounts,
    "refinement-run-counts",
    [RUN_COUNTS]
);

fn lock(counts: &Mutex<RunCounts>) -> std::sync::MutexGuard<'_, RunCounts> {
    counts.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The last count, zero before the first one is read. A stale one is read again beside the window.
fn recent_run_count(app: &App, agent_name: &str, workspace_id: Option<&str>) -> usize {
    let Some(counts) = app.kernel.slots.get(&RUN_COUNTS) else { return 0 };
    let key = (agent_name.to_owned(), workspace_id.map(str::to_owned));
    let now = app.now();
    let last = {
        let mut counts = lock(counts);
        let entry = counts.entry(key.clone()).or_default();
        let fresh = entry.read_at.is_some_and(|at| (0..COUNT_STALE_MS).contains(&(now - at)));
        if fresh || std::mem::replace(&mut entry.reading, true) {
            return entry.count;
        }
        entry.count
    };
    let (history, asked) = (RunHistory::of(app), key.clone());
    let started = app.run_apart(
        move || Ok(history.evidence(&asked.0, asked.1.as_deref()).len()),
        move |app, count| {
            let now = app.now();
            let Some(counts) = app.kernel.slots.get_mut(&RUN_COUNTS) else { return };
            let mut counts = lock(counts);
            let entry = counts.entry(key).or_default();
            *entry = RunCount { count: count.unwrap_or(entry.count), read_at: Some(now), reading: false };
        },
    );
    if started.is_err()
        && let Some(entry) = lock(counts).get_mut(&(agent_name.to_owned(), workspace_id.map(str::to_owned)))
    {
        entry.reading = false;
    }
    last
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
            let count = recent_run_count(app, agent_name, workspace_id.as_deref());
            to_ui_view(subagent_refinement_view(&loaded, enabled(app), count))
        }
        Err(err) => fallback(err),
    }
}

/// The resolved proposal model (`ResolvedModelRuntime`).
struct ProposalRuntime(TitleModelRuntime);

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
            max_tokens: Some(f64::from(call.max_tokens)),
            cache_retention: Some(call.cache_retention),
            headers: self.0.headers.clone(),
            ..SimpleStreamOptions::default()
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

/// `resolveProposalRuntime`'s models: the Subagents default model, then the Agent Slider's stops, then each
/// connected provider's default model.
fn proposal_candidates(app: &App) -> Vec<(String, String)> {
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
    candidates
}

/// `resolveProposalRuntime`: the first model that resolves and is not an agent harness.
fn proposal_runtime(pi: &PiRuntime, candidates: Vec<(String, String)>) -> Option<ProposalRuntime> {
    candidates.into_iter().find_map(|(provider_id, model_id)| {
        if provider_id.is_empty() || model_id.is_empty() || is_acp_harness_provider(&provider_id) {
            return None;
        }
        let resolved = pi.title_runtime(&provider_id, &model_id).ok()?;
        (!is_acp_harness_provider(&resolved.provider_id)).then_some(ProposalRuntime(resolved))
    })
}

/// `subagents:refinements:suggest` from the agent's sheet: a model may take half a minute, so it is asked beside
/// the window. `None`: the sheet gets the answer later.
pub fn suggest_apart(
    app: &mut App,
    agent_name: &str,
    scope: &str,
) -> Option<Result<ui::SubagentRefinementProposal, String>> {
    let sheet = app.settings_ui.subagents.inspecting_agent_id.clone().unwrap_or_default();
    let ask = match suggest(app, agent_name, scope) {
        Ok(ask) => ask,
        Err(refused) => return Some(Err(refused)),
    };
    let started = app.run_apart(ask, move |app, answer| {
        ui::refinement_suggested(app, &sheet, answer);
        app.sync();
    });
    started.err().map(Err)
}

/// `subagents:refinements:suggest` (`suggestRefinement`): what asks a model for one. It waits for the model.
pub fn suggest(
    app: &App,
    agent_name: &str,
    scope: &str,
) -> Result<impl FnOnce() -> Result<ui::SubagentRefinementProposal, String> + Send + 'static, String> {
    let env = env_map(app);
    if !subagent_refinements_enabled(&env) {
        return Err("Subagent refinements are disabled.".to_owned());
    }
    if !aiden_subagents::custom_agents::is_valid_custom_agent_name(agent_name) {
        return Err("Invalid subagent name.".to_owned());
    }
    let (scope_key, workspace_id) = resolve_scope(app, scope)?;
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
    let (store, history, agent_name) = (store(app), RunHistory::of(app), agent_name.to_owned());
    let (pi, candidates) = (app.services.pi_runtime.clone(), proposal_candidates(app));
    let bills = Bills {
        limits: app.services.limits.clone(),
        providers: app.services.providers.clone(),
        clock: Arc::clone(&app.env.clock),
    };
    Ok(move || {
        let evidence = history.evidence(&agent_name, workspace_id.as_deref());
        let owner = aiden_generation_core::contracts::UsageOwner::Chat(REFINEMENT_SPENDING_OWNER.to_owned());
        let spending_refusal =
            bills.limits.check_spending_refusal(&owner).map(|view| crate::turns::spending_refusal(&view));
        // Only resolved once the cheaper refusals have passed, as in TS.
        let runtime = pi
            .as_ref()
            .filter(|_| !evidence.is_empty() && spending_refusal.is_none())
            .and_then(|pi| proposal_runtime(pi, candidates));
        let spender = runtime.as_ref().map(|r| |message: &AssistantMessage| bills.record_spending(&r.0, message));
        let usage_recorder = runtime.as_ref().map(|r| |message: &AssistantMessage| bills.record_usage(&r.0, message));
        let proposal = suggest_subagent_refinement(
            SuggestRefinementInput {
                enabled: true,
                agent_name: &agent_name,
                scope_key: &scope_key,
                evidence,
                store: &store,
                spending_refusal,
                verify_response_model,
                aliases: aliases.as_ref(),
                timeout_ms: REFINEMENT_PROPOSAL_TIMEOUT_MS,
                now_ms: bills.clock.now_ms() as f64,
                record_spending: spender.as_ref().map(|f| f as &dyn Fn(&AssistantMessage)),
                record_usage: usage_recorder.as_ref().map(|f| f as &dyn Fn(&AssistantMessage)),
            },
            runtime.as_ref().map(|r| r as &dyn RefinementProposalRuntime),
            pi.is_some(),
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
    })
}

/// What a proposal's reply is written to.
struct Bills {
    limits: Limits,
    providers: ProviderBook,
    clock: Arc<dyn aiden_core::Clock>,
}

impl Bills {
    /// `recordSpending` for the proposal reply.
    fn record_spending(&self, runtime: &TitleModelRuntime, message: &AssistantMessage) {
        let owner = aiden_limits::spending_core::SpendingOwner::chat(REFINEMENT_SPENDING_OWNER);
        drop(self.limits.spending.record_answer(&owner, &runtime.provider_id, message.usage.cost.total));
    }

    /// `recordUsage` (`source: "subagent"`) for the proposal reply.
    fn record_usage(&self, runtime: &TitleModelRuntime, message: &AssistantMessage) {
        let usage = aiden_chat_orchestration::usage::ResponseUsage::from_assistant(
            message,
            &runtime.model,
            runtime.local,
            "subagent",
            self.clock.now_ms() as f64,
        );
        self.limits.usage_recorder(self.providers.clone()).record(&usage);
    }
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
