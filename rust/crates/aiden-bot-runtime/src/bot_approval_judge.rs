//! The Auto judge for Bots (`main/services/bot-runtime/bot-approval-judge.ts`).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_judge::{ApprovalJudge, ApprovalJudgeComplete, ApprovalJudgeInput, ApprovalJudgeRequest};
use aiden_approvals::coordinator::AbortSignal;
use aiden_approvals::model_complete::{ApprovalJudgeAccounting, ApprovalJudgeRuntime, approval_judge_complete};
use aiden_limits::spending_service::response_cost_usd;
use aiden_limits::usage_store::UsageRequestRecord;
use aiden_pi_ai::types::AssistantMessage;

use crate::error::{BotError, BotResult, BotSignal};

/// `BotApprovalJudgeInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalJudgeInput {
    /// The run the call belongs to.
    pub run: String,
    /// Request ids of the run.
    pub request_ids: Vec<Option<String>>,
    /// Identifies the effect (tool and exact arguments).
    pub effect: String,
    /// The action as the card shows it, arguments redacted.
    pub action: String,
    /// What the owner asked for in this run.
    pub request: String,
}

/// The resolved judge model runtime.
pub struct BotJudgeRuntime {
    /// The judge runtime.
    pub judge: Arc<ApprovalJudgeRuntime>,
    /// Whether this runtime's requests cost money.
    pub counts_spend: Arc<dyn Fn() -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>,
}

/// `BotApprovalJudgeDeps`.
#[derive(Clone)]
pub struct BotApprovalJudgeDeps {
    /// The Bot's instructions, as its job.
    pub job: Arc<dyn Fn(&str) -> BotResult<Option<String>> + Send + Sync>,
    /// The model that judges for this Bot, or `None` when no model can judge.
    pub runtime: Arc<dyn Fn(&str, Option<&BotSignal>) -> Option<BotJudgeRuntime> + Send + Sync>,
    /// Record a usage entry.
    pub record_usage: Arc<dyn Fn(UsageRequestRecord) + Send + Sync>,
    /// Count a judge call's cost toward the Bot's spending.
    pub record_spend: Arc<
        dyn Fn(String, Vec<Option<String>>, f64) -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> + Send + Sync,
    >,
    /// A cost that couldn't be counted.
    pub on_spend_error: Option<Arc<dyn Fn(&str, String) + Send + Sync>>,
    /// Timeout in milliseconds.
    pub timeout_ms: Option<u64>,
    /// Runs whose verdicts are kept at once.
    pub runs_kept: Option<usize>,
}

/// The judge port (`BotToolAssemblyPorts["judge"]`).
pub type BotApprovalJudge = Arc<
    dyn Fn(&str, BotApprovalJudgeInput, Option<BotSignal>) -> Pin<Box<dyn Future<Output = &'static str> + Send>>
        + Send
        + Sync,
>;

fn block_on_local<T>(future: impl Future<Output = T> + Send) -> Option<T> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    Some(runtime.block_on(future))
}

struct JudgeComplete {
    bot_id: String,
    request_ids: Vec<Option<String>>,
    deps: BotApprovalJudgeDeps,
}

impl ApprovalJudgeComplete for JudgeComplete {
    fn complete(&self, request: &ApprovalJudgeRequest, signal: &AbortSignal) -> Result<String, String> {
        let bot_signal = BotSignal::new();
        let bot_signal_for_listener = bot_signal.clone();
        let id = signal.add_listener(move || bot_signal_for_listener.abort("The judge was cancelled."));
        if signal.aborted() {
            bot_signal.abort("The judge was cancelled.");
        }
        let resolved = (self.deps.runtime)(&self.bot_id, Some(&bot_signal))
            .ok_or_else(|| "No model can judge for this Bot.".to_owned());
        let resolved = match resolved {
            Ok(resolved) => resolved,
            Err(error) => {
                signal.remove_listener(id);
                return Err(error);
            }
        };
        let bot_id = self.bot_id.clone();
        let request_ids = self.request_ids.clone();
        let counts_spend = Arc::clone(&resolved.counts_spend);
        let record_usage = Arc::clone(&self.deps.record_usage);
        let record_spend = Arc::clone(&self.deps.record_spend);
        let on_spend_error = self.deps.on_spend_error.clone();
        let accounting = Arc::new(ApprovalJudgeAccounting {
            record_usage: Arc::new(move |record: UsageRequestRecord| record_usage(record)),
            count_spend: Arc::new(move |message: &AssistantMessage| {
                let usd = response_cost_usd(Some(message.usage.cost.total));
                if usd <= 0.0 {
                    return;
                }
                let counts = block_on_local(async { counts_spend().await }).unwrap_or(true);
                if counts
                    && let Err(error) =
                        block_on_local(async { record_spend(bot_id.clone(), request_ids.clone(), usd).await })
                            .unwrap_or_else(|| Err(BotError::new("The spend recorder is unavailable.")))
                    && let Some(report) = &on_spend_error
                {
                    report(&bot_id, error.message().to_owned());
                }
            }),
        });
        let complete = approval_judge_complete(Arc::clone(&resolved.judge), accounting);
        let result = complete.complete(request, signal);
        signal.remove_listener(id);
        result
    }
}

fn judge_for(
    runs: &Arc<Mutex<(HashMap<String, Arc<ApprovalJudge>>, VecDeque<String>)>>,
    deps: &BotApprovalJudgeDeps,
    bot_id: &str,
    input: &BotApprovalJudgeInput,
    kept: usize,
) -> Arc<ApprovalJudge> {
    let key = format!("{bot_id}\u{0}{}", input.run);
    let mut guard = runs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(existing) = guard.0.get(&key).cloned() {
        guard.1.retain(|entry| entry != &key);
        guard.1.push_back(key);
        return existing;
    }
    let complete: Arc<dyn ApprovalJudgeComplete> = Arc::new(JudgeComplete {
        bot_id: bot_id.to_owned(),
        request_ids: input.request_ids.clone(),
        deps: deps.clone(),
    });
    let judge = Arc::new(ApprovalJudge::new(Some(complete), deps.timeout_ms));
    guard.0.insert(key.clone(), Arc::clone(&judge));
    guard.1.push_back(key);
    while guard.1.len() > kept {
        if let Some(old) = guard.1.pop_front() {
            guard.0.remove(&old);
        }
    }
    judge
}

/// `createBotApprovalJudge`.
pub fn create_bot_approval_judge(deps: BotApprovalJudgeDeps) -> BotApprovalJudge {
    let runs: Arc<Mutex<(HashMap<String, Arc<ApprovalJudge>>, VecDeque<String>)>> =
        Arc::new(Mutex::new((HashMap::new(), VecDeque::new())));
    let kept = deps.runs_kept.unwrap_or(100).max(1);
    Arc::new(move |bot_id, input, signal| {
        let deps = deps.clone();
        let runs = Arc::clone(&runs);
        let bot_id = bot_id.to_owned();
        Box::pin(async move {
            let judge = judge_for(&runs, &deps, &bot_id, &input, kept);
            let job = (deps.job)(&bot_id).unwrap_or(None).unwrap_or_default();
            let job = if job.trim().is_empty() { None } else { Some(job) };
            let judge_input = ApprovalJudgeInput {
                effect: input.effect.clone(),
                action: input.action.clone(),
                request: input.request.clone(),
                job,
            };
            let coordinator_signal = AbortSignal::new();
            let listener = signal.as_ref().map(|signal| {
                let coordinator_signal = coordinator_signal.clone();
                signal.add_listener(move || coordinator_signal.abort())
            });
            if signal.as_ref().is_some_and(BotSignal::aborted) {
                coordinator_signal.abort();
            }
            let result =
                tokio::task::spawn_blocking(move || judge.judge(&judge_input, Some(&coordinator_signal))).await;
            if let (Some(signal), Some(listener)) = (&signal, listener) {
                signal.remove_listener(listener);
            }
            match result {
                Ok(verdict) => verdict.verdict(),
                Err(_) => "defer",
            }
        })
    })
}
