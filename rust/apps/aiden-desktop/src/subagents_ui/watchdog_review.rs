//! The second model that reviews a helper's work (TS llm-client `createWatchdogControllerForRun`):
//! which runs it reviews, which model it is, and what its call may spend and is counted to. Child of
//! `subagent_supervisor_bridge`.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_analytics::subagent_diagnostics::{
    SubagentProcessDiagnostic, SubagentRuntimeFailureRecord, create_subagent_diagnostic_id,
};
use aiden_limits::spending_core::SpendingOwner;
use aiden_pi_ai::{
    AssistantMessageEvent, CacheRetention, Content, Message, MessageContent, Model, SimpleStreamOptions, StopReason,
    UserMessage,
};
use aiden_subagent_tools::watchdog::core::EffectiveSubagentWatchdogConfig;
use aiden_subagent_tools::watchdog::runner::{
    CheckSpendingRefusalFn, LogWatchdogFailureFn, NO_WATCHDOG_MESSAGE, RecordUsageFn, RunSubagentWatchdogCallInput,
    SubagentWatchdogCallOutcome, SubagentWatchdogController, WatchdogFailureCode, WatchdogInvokeFn,
    WatchdogModelCaller, WatchdogModelResponse, run_subagent_watchdog_call,
};
use aiden_subagents::authority_v2::SubagentAuthorityV2;
use aiden_subagents::contracts::SubagentTaskRequest;
use aiden_subagents::eligibility::is_acp_harness_provider;
use aiden_subagents::supervisor::{ResolvedSupervisorChildModel, SubagentRunIdentity};

use super::super::DesktopSubagentRuntime;
use super::DesktopSupervisorHooks;
use crate::turns::generation::PiRuntime;

/// `invokeWatchdog`: what a review says when there is no model for it.
const NO_MODEL: &str = "No eligible non-ACP model is available for the subagent watchdog.";

/// The model that reviews one helper (`resolveWatchdogRuntime`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reviewer {
    provider_id: String,
    model_id: String,
    thinking_level: String,
}

/// The model picked in Settings at its own effort ("off" unless set), or else the helper's own model
/// at the helper's effort. A model that runs as an agent of its own cannot review.
fn reviewer(config: &EffectiveSubagentWatchdogConfig, child: &ResolvedSupervisorChildModel) -> Option<Reviewer> {
    let (provider_id, model_id, thinking_level) = match config.model.as_deref() {
        Some(picked) => {
            let (provider, model) = picked.split_once('/')?;
            (provider, model, config.effort.as_deref().unwrap_or("off"))
        }
        None => (&*child.provider_id, &*child.model_id, config.effort.as_deref().unwrap_or(&child.thinking_level)),
    };
    (!provider_id.is_empty() && !model_id.is_empty() && !is_acp_harness_provider(provider_id)).then(|| Reviewer {
        provider_id: provider_id.to_owned(),
        model_id: model_id.to_owned(),
        thinking_level: thinking_level.to_owned(),
    })
}

/// What a review may spend and where its answer is counted (`checkSpendingRefusal`,
/// `recordSpending`, `recordUsage`): the chat's spending, and Usage as `subagent`.
fn accounting(
    pi: &PiRuntime,
    chat_id: &str,
    model: &Model,
) -> (Option<CheckSpendingRefusalFn>, Option<RecordUsageFn>, Option<RecordUsageFn>) {
    let Some(bridge) = pi.usage_limit_bridge() else { return (None, None, None) };
    let providers = pi.provider_book();
    let local = providers.get(&model.provider).is_some_and(|provider| {
        aiden_provider_prefs::helpers::is_local_provider_deployment(
            provider.deployment.as_deref(),
            Some(provider.base_url.as_str()),
        )
    });
    let owner = SpendingOwner::chat(chat_id);
    let refusal: CheckSpendingRefusalFn = {
        let (spending, owner) = (Arc::clone(&bridge.limits.spending), owner.clone());
        Arc::new(move || {
            let refusal = spending.refusal(&owner, None).map_err(|error| error.to_string());
            Box::pin(async move { refusal })
        })
    };
    let spent: RecordUsageFn = {
        let spending = Arc::clone(&bridge.limits.spending);
        Arc::new(move |answer: WatchdogModelResponse| {
            let total = answer.message.as_ref().map(|message| message.usage.cost.total);
            let cost = aiden_limits::spending_service::response_cost_usd(total);
            if cost > 0.0 && aiden_limits::spending_service::spend_counts(local, || Ok(None)) {
                drop(spending.record(&owner, cost));
            }
            Box::pin(async {})
        })
    };
    let recorder = bridge.limits.usage_recorder(providers);
    let used: RecordUsageFn = {
        let (model, clock) = (model.clone(), Arc::clone(&bridge.clock));
        Arc::new(move |answer: WatchdogModelResponse| {
            if let Some(message) = answer.message.as_deref() {
                recorder.record(&aiden_chat_orchestration::usage::ResponseUsage::from_assistant(
                    message,
                    &model,
                    local,
                    "subagent",
                    clock.now_ms() as f64,
                ));
            }
            Box::pin(async {})
        })
    };
    (Some(refusal), Some(spent), Some(used))
}

/// The review's one request over the shared helper call: no tools, a short answer, no prompt cache.
fn caller(pi: PiRuntime, now_ms: Arc<dyn Fn() -> i64 + Send + Sync>) -> WatchdogModelCaller {
    Arc::new(move |req, signal| {
        let (pi, now_ms) = (pi.clone(), Arc::clone(&now_ms));
        Box::pin(async move {
            let messages = vec![Message::User(UserMessage {
                content: MessageContent::Text(req.user_prompt),
                timestamp: now_ms() as f64,
            })];
            let options = SimpleStreamOptions {
                max_tokens: Some(f64::from(req.max_tokens)),
                cache_retention: Some(CacheRetention::None),
                reasoning: req.reasoning,
                ..SimpleStreamOptions::default()
            };
            // TS wraps the Watchdog's stream with the same inference isolation.
            let (mut stream, abort) = crate::subagent_inference::stream_helper_call(
                &pi,
                None,
                &req.provider_id,
                &req.model_id,
                &options,
                req.system_prompt,
                messages,
                Vec::new(),
            )?;
            let reader = tokio::task::spawn_blocking(move || {
                let mut last = None;
                let poll = std::time::Duration::from_millis(25);
                loop {
                    if signal.is_cancelled() {
                        abort.abort();
                        break;
                    }
                    match stream.next_event_timeout(poll) {
                        Ok(Some(AssistantMessageEvent::Done { reason, message })) => last = Some((message, reason)),
                        Ok(Some(AssistantMessageEvent::Error { reason, error })) => last = Some((error, reason)),
                        Ok(Some(_)) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                last
            });
            let Some((message, stop)) = reader.await.map_err(|error| error.to_string())? else {
                return Err(NO_WATCHDOG_MESSAGE.to_owned());
            };
            let text =
                message.content.iter().filter_map(|c| if let Content::Text(t) = c { Some(&*t.text) } else { None });
            Ok(WatchdogModelResponse {
                observed_model: Some(message.model.clone()),
                stop_reason: match stop {
                    StopReason::Error => "error",
                    StopReason::Aborted => "aborted",
                    StopReason::Length => "length",
                    StopReason::ToolUse => "toolUse",
                    _ => "stop",
                }
                .to_owned(),
                text: text.collect(),
                had_tool_calls: message.content.iter().any(|c| matches!(c, Content::ToolCall(_))),
                message: Some(Arc::new(message)),
            })
        })
    })
}

/// `logWatchdogFailure`: why a review gave no verdict, in the helper runtime journal.
fn failure_log(
    runtime: &DesktopSubagentRuntime,
    identity: &SubagentRunIdentity,
    generation_id: &str,
    reviewer: &Reviewer,
) -> Option<LogWatchdogFailureFn> {
    let journal = Arc::clone(&runtime.run_writer()?.runtime_diagnostics);
    let (run_id, child_id) = (identity.run_id.clone(), identity.child_id.clone());
    let (generation_id, reviewer) = (generation_id.to_owned(), reviewer.clone());
    Some(Arc::new(move |code, detail| {
        let (failure, code) = match code {
            WatchdogFailureCode::ProviderFailure => ("provider", "provider_failure"),
            WatchdogFailureCode::Runtime => ("policy", "unknown"),
            WatchdogFailureCode::InvalidMessage => ("policy", "invalid_message"),
        };
        journal.write_failure(&SubagentRuntimeFailureRecord {
            diagnostic_id: create_subagent_diagnostic_id(),
            run_id: Some(run_id.clone()),
            generation_id: Some(generation_id.clone()),
            child_id: Some(child_id.clone()),
            provider_id: reviewer.provider_id.clone(),
            model_id: reviewer.model_id.clone(),
            failure: failure.to_owned(),
            attempts: 1,
            diagnostics: vec![SubagentProcessDiagnostic {
                stage: "runtime".to_owned(),
                code: code.to_owned(),
                duration_ms: None,
                exit_code: None,
                provider_category: None,
                detail: Some(format!("watchdog: {detail}")),
            }],
        });
    }))
}

impl DesktopSupervisorHooks {
    /// `subagentWatchdogEligible`: ordinary attended chats only, never a Bot's, on the durable run
    /// store, while the watchdog is on.
    fn watchdog_eligible(&self, config: &EffectiveSubagentWatchdogConfig) -> bool {
        let audience = self.runtime.turn_audience(&self.chat_id);
        config.enabled
            && !audience.bot
            && !audience.unattended
            && !audience.assistant
            && self.runtime.subagent_tools.run_store_v2.is_some()
    }

    /// `folderPath ?? runInfo.workspaceRoot`: approved WATCHDOG.md is read from the chat's own folder,
    /// never from a helper's worktree, which the helper can write to.
    fn guidance_root(&self) -> Option<PathBuf> {
        self.runtime
            .subagent_tools
            .resolve_workspace_record(&self.workspace_id, None)
            .and_then(|record| record.folder_path)
            .map(PathBuf::from)
            .or_else(|| self.workspace_root.clone())
    }

    /// TS `createWatchdogController({ ... })` for one prepared depth-1 run: built before the child
    /// starts, so mid-run checks, the boundary review and a detach share one controller. `child` is
    /// the model the helper runs on.
    pub(crate) fn prepared_watchdog_controller(
        &self,
        identity: &SubagentRunIdentity,
        task: &SubagentTaskRequest,
        authority: &SubagentAuthorityV2,
        child: &ResolvedSupervisorChildModel,
    ) -> Option<Arc<SubagentWatchdogController>> {
        let tools = &self.runtime.subagent_tools;
        let config = tools.effective_watchdog_config();
        if authority.depth != 1 || !self.watchdog_eligible(&config) {
            return None;
        }
        let root = self.guidance_root()?;
        let picked = reviewer(&config, child);
        let (runtime, identity) = (Arc::clone(&self.runtime), identity.clone());
        let (chat_id, generation_id) = (self.chat_id.clone(), self.generation_id.clone());
        let (role, label, child_task) = (task.role.as_str().to_owned(), task.label.clone(), task.task.clone());
        let invoke: WatchdogInvokeFn = Arc::new(
            move |trigger, changed_files, lsp_diagnostics, recent_work, recent_tool_events, guidance, signal| {
                let (runtime, identity, picked) = (Arc::clone(&runtime), identity.clone(), picked.clone());
                let (chat_id, generation_id) = (chat_id.clone(), generation_id.clone());
                let (child_role, child_label, child_task) = (role.clone(), label.clone(), child_task.clone());
                Box::pin(async move {
                    let resolved = picked.zip(runtime.pi_runtime.get()).and_then(|(reviewer, pi)| {
                        let model = pi.child_model_value(&reviewer.provider_id, &reviewer.model_id).ok()?;
                        Some((reviewer, serde_json::from_value::<Model>(model).ok()?, pi))
                    });
                    let Some((reviewer, model, pi)) = resolved else {
                        return SubagentWatchdogCallOutcome::Unavailable { reason: NO_MODEL.to_owned() };
                    };
                    let verification = crate::subagent_model_policy::live_response_model_verification(
                        &runtime.subagent_tools,
                        &reviewer.provider_id,
                        &reviewer.model_id,
                    );
                    let (check_spending_refusal, record_spending, record_usage) = accounting(&pi, &chat_id, &model);
                    let clock = Arc::clone(&runtime.subagent_tools);
                    run_subagent_watchdog_call(RunSubagentWatchdogCallInput {
                        provider_id: reviewer.provider_id.clone(),
                        model_id: reviewer.model_id.clone(),
                        thinking_level: Some(reviewer.thinking_level.clone()),
                        trigger,
                        child_role,
                        child_label,
                        child_task,
                        changed_files,
                        lsp_diagnostics,
                        recent_work,
                        recent_tool_events,
                        trusted_watchdog_guidance: guidance.map(|guidance| guidance.content),
                        verify_response_model: verification.is_some(),
                        model_aliases: verification.and_then(|policy| policy.aliases).unwrap_or_default(),
                        check_spending_refusal,
                        record_usage,
                        record_spending,
                        log_failure: failure_log(&runtime, &identity, &generation_id, &reviewer),
                        caller: caller(pi, Arc::new(move || clock.now_ms())),
                        signal,
                        timeout_ms: None,
                    })
                    .await
                })
            },
        );
        Some(Arc::new(tools.create_watchdog_controller(root, true, invoke)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_subagent_tools::watchdog::core::SubagentWatchdogCadence;
    use aiden_subagents::wire::SubagentModelSelectionSource;

    fn picked(model: Option<&str>, effort: Option<&str>, child_provider: &str) -> Option<(String, String, String)> {
        let config = EffectiveSubagentWatchdogConfig {
            enabled: true,
            cadence: SubagentWatchdogCadence::Boundary,
            model: model.map(str::to_owned),
            effort: effort.map(str::to_owned),
            mid_run_every_tool_calls: 3,
            fail_closed_on_error: false,
            lsp_prepass: true,
        };
        let child = ResolvedSupervisorChildModel {
            provider_id: child_provider.to_owned(),
            model_id: "helper".to_owned(),
            thinking_level: "high".to_owned(),
            selection_source: SubagentModelSelectionSource::Inherited,
            context_window: None,
        };
        reviewer(&config, &child).map(|r| (r.provider_id, r.model_id, r.thinking_level))
    }

    /// `resolveWatchdogRuntime` (`llm-client.ts:2856-2880`).
    #[test]
    fn the_reviewer_is_the_picked_model_or_the_helpers_own() {
        let some = |p: &str, m: &str, t: &str| Some((p.to_owned(), m.to_owned(), t.to_owned()));
        assert_eq!(picked(None, None, "openai"), some("openai", "helper", "high"));
        assert_eq!(picked(None, Some("low"), "openai"), some("openai", "helper", "low"));
        assert_eq!(picked(Some("a/b/c"), None, "openai"), some("a", "b/c", "off"));
        assert_eq!(picked(Some("a/b"), Some("low"), "openai"), some("a", "b", "low"));
        assert_eq!(picked(Some("a/"), None, "openai"), None);
        assert_eq!(picked(None, None, "antigravity"), None);
        assert_eq!(picked(Some("antigravity/x"), None, "openai"), None);
    }
}
