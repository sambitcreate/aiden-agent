//! The model call of a helper's Watchdog (`createWatchdogControllerForRun`,
//! `main/services/llm-client.ts`): which model checks the helper, how the request is sent, and
//! what it costs the chat.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_limits::spending_core::SpendingOwner;
use aiden_pi_ai::{
    AssistantMessage, AssistantMessageEvent, CacheRetention, Message, MessageContent, Model, SimpleStreamOptions,
    UserMessage,
};
use aiden_subagent_tools::watchdog::core::EffectiveSubagentWatchdogConfig;
use aiden_subagent_tools::watchdog::runner::{
    CheckSpendingRefusalFn, RecordUsageFn, RunSubagentWatchdogCallInput, SubagentWatchdogCallOutcome, WatchdogInvokeFn,
    WatchdogModelCaller, run_subagent_watchdog_call,
};
use aiden_subagents::contracts::SubagentTaskRequest;
use aiden_subagents::supervisor::ResolvedSupervisorChildModel;

use super::{DesktopSubagentRuntime, child_usage};
use crate::subagent_inference::HelperCall;
use crate::turns::generation::PiRuntime;

/// `provider/model` and effort of the check (`resolveWatchdogRuntime`): the model chosen in
/// Settings, which thinks only with an effort of its own, else the helper's.
struct WatchdogModel {
    provider_id: String,
    model_id: String,
    effort: String,
}

fn watchdog_model(
    config: &EffectiveSubagentWatchdogConfig,
    helper: &ResolvedSupervisorChildModel,
) -> Option<WatchdogModel> {
    let effort = |fallback: &str| config.effort.clone().unwrap_or_else(|| fallback.to_owned());
    let Some(chosen) = config.model.as_deref() else {
        return Some(WatchdogModel {
            provider_id: helper.provider_id.clone(),
            model_id: helper.model_id.clone(),
            effort: effort(&helper.thinking_level),
        });
    };
    let (provider, model) = chosen.split_once('/').filter(|(p, m)| !p.is_empty() && !m.is_empty())?;
    Some(WatchdogModel { provider_id: provider.to_owned(), model_id: model.to_owned(), effort: effort("off") })
}

/// `invokeWatchdog` for one helper of `chat_id`.
pub(super) fn watchdog_invoke(
    runtime: &Arc<DesktopSubagentRuntime>,
    chat_id: &str,
    config: &EffectiveSubagentWatchdogConfig,
    task: &SubagentTaskRequest,
    helper: &ResolvedSupervisorChildModel,
) -> WatchdogInvokeFn {
    let (runtime, chat_id) = (Arc::clone(runtime), chat_id.to_owned());
    let model = watchdog_model(config, helper).map(Arc::new);
    let (role, label, task) = (task.role.as_str().to_owned(), task.label.clone(), task.task.clone());
    Arc::new(move |trigger, changed_files, lsp_diagnostics, recent_work, recent_tool_events, guidance, signal| {
        let unavailable = |reason: &str| SubagentWatchdogCallOutcome::Unavailable { reason: reason.to_owned() };
        let Some(model) = model.clone() else {
            let outcome = unavailable("No eligible non-ACP model is available for the subagent watchdog.");
            return Box::pin(async move { outcome });
        };
        let Some(pi) = runtime.pi_runtime.get() else {
            let outcome = unavailable("Model runtime is not ready.");
            return Box::pin(async move { outcome });
        };
        let verification = crate::subagent_model_policy::live_response_model_verification(
            &runtime.subagent_tools,
            &model.provider_id,
            &model.model_id,
        );
        let ledger = Ledger::new(&pi, &chat_id, &model);
        Box::pin(run_subagent_watchdog_call(RunSubagentWatchdogCallInput {
            provider_id: model.provider_id.clone(),
            model_id: model.model_id.clone(),
            thinking_level: Some(model.effort.clone()),
            trigger,
            child_role: role.clone(),
            child_label: label.clone(),
            child_task: task.clone(),
            changed_files,
            lsp_diagnostics,
            recent_work,
            recent_tool_events,
            trusted_watchdog_guidance: guidance.map(|guidance| guidance.content),
            verify_response_model: verification.is_some(),
            model_aliases: verification.and_then(|policy| policy.aliases).unwrap_or_else(HashMap::new),
            check_spending_refusal: ledger.check,
            record_usage: ledger.usage,
            record_spending: ledger.spending,
            caller: caller(pi, runtime.subagent_tools.now_ms() as f64),
            signal,
            timeout_ms: None,
        }))
    })
}

/// What ties the check to the chat's limit and to Usage; empty without the limits service.
#[derive(Default)]
struct Ledger {
    check: Option<CheckSpendingRefusalFn>,
    spending: Option<RecordUsageFn>,
    usage: Option<RecordUsageFn>,
}

impl Ledger {
    fn new(pi: &PiRuntime, chat_id: &str, chosen: &WatchdogModel) -> Self {
        let Some(bridge) = pi.usage_limit_bridge().filter(|_| !chat_id.is_empty()) else { return Self::default() };
        let owner = SpendingOwner::chat(chat_id);
        let check: CheckSpendingRefusalFn = {
            let (spending, owner) = (Arc::clone(&bridge.limits.spending), owner.clone());
            Arc::new(move || {
                let refusal = spending.refusal(&owner, None).map_err(|error| error.to_string());
                Box::pin(async move { refusal })
            })
        };
        let local = child_usage::runs_locally(pi, &chosen.provider_id);
        let spending: RecordUsageFn = {
            let spending = Arc::clone(&bridge.limits.spending);
            Arc::new(move |message: &AssistantMessage| {
                let cost = aiden_limits::spending_service::response_cost_usd(Some(message.usage.cost.total));
                if !local
                    && cost > 0.0
                    && let Err(error) = spending.record(&owner, cost)
                {
                    eprintln!("subagents: a watchdog check's cost was not saved: {error}");
                }
            })
        };
        let model = pi.child_model_value(&chosen.provider_id, &chosen.model_id).ok();
        let model: Option<Model> = model.and_then(|model| serde_json::from_value(model).ok());
        let usage = model.and_then(|model| child_usage::answer_recorder(pi, &model, "subagent"));
        Self { check: Some(check), spending: Some(spending), usage }
    }
}

/// `WatchdogModelCaller` over the desktop's model runtime: one request without tools, retries or a
/// prompt cache, through the helpers' own inference path.
fn caller(pi: PiRuntime, now: f64) -> WatchdogModelCaller {
    Arc::new(move |request, signal| {
        let pi = pi.clone();
        Box::pin(async move {
            let text = MessageContent::Text(request.user_prompt);
            let options = SimpleStreamOptions {
                reasoning: request.reasoning,
                max_tokens: Some(f64::from(request.max_tokens)),
                cache_retention: Some(CacheRetention::None),
                ..SimpleStreamOptions::default()
            };
            let (mut stream, abort) = crate::subagent_inference::stream_helper_call(
                &pi,
                HelperCall::Alone(options),
                &request.provider_id,
                &request.model_id,
                request.system_prompt,
                vec![Message::User(UserMessage { content: text, timestamp: now })],
                Vec::new(),
            )?;
            let reader = tokio::task::spawn_blocking(move || {
                let mut answer = None;
                let poll = std::time::Duration::from_millis(25);
                loop {
                    if signal.is_cancelled() {
                        abort.abort();
                        break;
                    }
                    match stream.next_event_timeout(poll) {
                        Ok(Some(
                            AssistantMessageEvent::Done { message, .. }
                            | AssistantMessageEvent::Error { error: message, .. },
                        )) => answer = Some(message),
                        Ok(Some(_)) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                answer
            });
            let answer = reader.await.map_err(|error| error.to_string())?;
            answer.ok_or_else(|| "Watchdog did not return an assistant message.".to_owned())
        })
    })
}
